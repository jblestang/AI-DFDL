//! Layout computation, lowering, and memory-safety validation for the DFDL JIT backend.
//!
//! # Architecture Role
//!
//! This module bridges the high-level [`SemanticSchema`] IR produced by `dfdl-core` and the
//! low-level Cranelift code generator in `dfdl-jit`. Given a complex root element (or subtree),
//! [`JitRecordLayout::from_schema`] and [`JitRecordLayout::from_subtree`] flatten the schema
//! graph into fixed wire bit offsets and fixed destination record byte offsets, returning
//! [`JitError::UnsupportedSchema`] whenever a construct requires the full DFDL interpreter.
//!
//! # Destination Record Buffer Layout
//!
//! Every JIT-compiled record targets a flat, C-like destination byte buffer whose size is
//! rounded up to an 8-byte boundary (`record_size`):
//!
//! ```text
//! Byte offset:  0       4                       ...                     record_size
//!               +-------+-----------------------------------------------+
//! Flat record:  | (res) | aligned scalar fields & fixed-count arrays    |
//!               +-------+-----------------------------------------------+
//! Choice rec.:  | disc  | branch-specific aligned fields & arrays       |
//!               +-------+-----------------------------------------------+
//! ```
//!
//! - Bytes `[0..4)` are always reserved for a `u32` choice discriminant tag (populated for
//!   choice layouts and left unused for flat sequence layouts).
//! - Scalar slots of width `1`, `2`, `4`, or `8` bytes are naturally aligned to their width;
//!   `String` and `HexBinary` byte arrays use 1-byte alignment.
//!
//! # Key Invariants
//!
//! 1. **Framing order**: Scalar and complex element framing follows the DFDL §12.1 sequence
//!    `leadingSkip -> alignment -> initiator -> content`.
//! 2. **Uniform fill byte**: At most one distinct `dfdl:fillByte` value may appear across a
//!    JIT-compiled record so encoder gap-filling can initialize the wire buffer uniformly.
//! 3. **Sub-byte bitfields**: Non-byte-aligned fields are restricted to big-endian
//!    (`ByteOrder::BigEndian`), most-significant-bit-first (`BitOrder::MostSignificantBitFirst`)
//!    scalars spanning at most 64 bits from the start of the enclosing byte
//!    (`(wire_bit_offset % 8) + wire_bit_length <= 64`). Byte-aligned integer scalars must match
//!    their full natural bit width (`8`, `16`, `32`, or `64`), while IEEE floats and byte slices
//!    (`String`, `HexBinary`) must always be byte-aligned.
//! 4. **Array lowering strategy**: Fixed-count scalar arrays (`occursCountKind="fixed"` or
//!    `"implicit"`, `min_occurs == max_occurs <= MAX_JIT_ARRAY_ELEMENTS`) always emit a
//!    [`JitArrayMeta`] entry; arrays that satisfy [`JitArrayMeta::is_loop_eligible`] compile to
//!    a counted Cranelift loop, whereas ineligible arrays (e.g., `< 4` elements, sub-byte
//!    strides, or `String`/`HexBinary`) are also unrolled into indexed [`JitFieldMeta`] entries.
//!    Fixed-count complex arrays (`<= MAX_JIT_COMPLEX_ARRAY_ELEMENTS`) are statically unrolled
//!    into dot/bracket-qualified scalar fields (`elem[0].child`, ...).
//! 5. **Choice dispatch lowering**: Top-level `<xs:choice>` groups without `choiceDispatchKey`
//!    or explicit `choiceLength` are lowered when every JIT-eligible branch begins with a unique,
//!    byte-aligned 1-byte tag (`choiceBranchKey` or 1-byte static `initiator`) at the same
//!    `tag_bit_offset`. Unsupported branches are skipped while preserving 0-based schema branch
//!    discriminants, and layouts fail over to the interpreter if no branch is eligible, if
//!    sibling fields surround the choice, or if a nested choice appears.
//! 6. **Memory safety & fallback contract**: [`JitRecordLayout::validate`] enforces
//!    `MAX_JIT_RECORD_BYTES` (16 MiB) and `i32` (`Offset32`) bounds on all wire and destination
//!    offsets before Cranelift codegen. Any unsupported DFDL feature returns
//!    [`JitError::UnsupportedSchema`] so execution cleanly falls back to the interpreter.
//!
//! # Physical Codec Eligibility Matrix
//!
//! ```text
//! PhysicalCodecPlan variant       JIT-Eligible Conditions
//! ------------------------------  ---------------------------------------------------------------
//! BinaryStandardInt               !dynamic_length && MSBF && static byteOrder && valid width
//! BinaryFloat                     !dynamic_length && Ieee && MSBF && static byteOrder && 32/64-bit
//! BinaryBoolean                   standard rep (true: None/Empty/1, false: None/0), 1..=32 bits (GFD.240 §13.10)
//! BinaryHex                       !dynamic_length && explicit_bits.is_some() && byte-aligned
//! TextString                      is_plain_raw_text && encoding.is_static() && fixed_bit_length
//! Decimal/BigInt/BCD/Packed/Cal   Never (always falls back to interpreter)
//! TextNumber/Boolean/Cal/Hex/Rep  Never (always falls back to interpreter)
//! ```
//!
//! # Destination Alignment Example
//!
//! Given a flat sequence containing `flag: u8`, `id: u32`, `tag: string(3)`, and `ts: u64`,
//! `dst_byte_cursor` starts at `4` (past the reserved `u32` discriminant) and advances using
//! natural scalar alignment (`align_mask = align - 1`):
//!
//! ```text
//! Field   dst_size   align   dst_offset   next dst_byte_cursor
//! ------  ---------  ------  -----------  --------------------
//! flag    1          1       4            5
//! id      4          4       8 (padded)   12
//! tag     3          1       12           15
//! ts      8          8       16 (padded)  24 -> record_size = 24
//! ```
//!
//! # Lowering and Validation Pipeline
//!
//! ```text
//! SemanticSchema + root NodeId
//!   │
//!   ├─► check_subtree_capability(NativeJitDecoder)   [coarse static gate]
//!   ├─► flatten_term(child_id, cursors...)           [DFS lowering & DFDL framing]
//!   ├─► compute min_wire_bytes & 8-byte record_size  [flat or max-over-branches]
//!   └─► JitRecordLayout::validate()                  [Offset32 & bounds proof]
//!         │
//!         ▼
//!   JitRecordLayout  (consumed by Cranelift JIT decoder & encoder)
//! ```
//!
//! # DFDL Property Support Summary
//!
//! - `dfdl:byteOrder`: static `bigEndian` or `littleEndian` (sub-byte fields require `bigEndian`).
//! - `dfdl:bitOrder`: `mostSignificantBitFirst` only (`leastSignificantBitFirst` falls back).
//! - `dfdl:alignment` / `dfdl:alignmentUnits`: `automatic` (tracked via `fill_byte`) or `manual`
//!   when the static cursor is already aligned; scalar arrays disallow inter-element padding.
//! - `dfdl:leadingSkip`: supported on singleton elements and complex-array occurrences (tracked
//!   via `fill_byte`); disallowed on scalar arrays to preserve uniform loop strides.
//! - `dfdl:fillByte`: at most one distinct byte value per record; defaults to `0x00`.
//! - `dfdl:lengthKind`: fixed bit/char/implicit lengths only; `delimited`, `prefixed`, `pattern`,
//!   and expression lengths fall back to the interpreter.
//! - `dfdl:occursCountKind`: `fixed` or `implicit` with `minOccurs == maxOccurs`.
//! - `dfdl:binaryFloatRep`: `ieee` only (`ibm390Hex` / non-IEEE falls back).
//! - `dfdl:binaryBooleanTrueRep` / `FalseRep`: default (`""`/`NotSpecified` for true, `0` for false) only.
//! - `dfdl:choiceBranchKey` / `dfdl:initiator`: single-byte static tag on choice branch roots.
//!
//! # Choice Record Memory & Wire Layout
//!
//! For a top-level `<xs:choice>` with two branches (tag `'A'` -> `u16`, tag `'B'` -> `u32`),
//! both branches read their tag from the shared `tag_bit_offset` (e.g. bit `0`), write their
//! 0-based `discriminant` (`0u32` or `1u32`) into destination `[0..4)`, and place branch payload
//! fields starting at aligned byte offset `4`:
//!
//! ```text
//! Wire (Branch 0):  [ 'A' (8b) ][ u16 payload (16b) ]          min_wire_bytes = 3
//! Wire (Branch 1):  [ 'B' (8b) ][ u32 payload (32b) ]          min_wire_bytes = 5
//!
//! Dst (record_size = 8):
//!   [ 0..4: discriminant: u32 ][ 4..6: u16 (Branch 0) ]
//!   [ 0..4: discriminant: u32 ][ 4..8: u32 (Branch 1) ]
//! ```
//!
//! # Determinism
//!
//! Layout construction is pure, deterministic, and side-effect free over immutable
//! `&SemanticSchema` graphs, producing identical offsets across invocations.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (Simple Types and Infoset)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Framing, Alignment, Skip, Fill Byte)
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters and Initiators)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`lengthKind`)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers)
//! - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary Floats)
//! - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary Booleans)
//! - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180) (Nillable Elements)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and `occursCountKind`)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`outputValueCalc`)

use dfdl_core::infoset::DfdlSimpleType;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_sir::semantic::{
    ContentBoundary, DelimiterKind, EffectFlags, FramingPlan, PhysicalCodecPlan, RuntimeValue,
    SemanticSchema, SemanticTermKind,
};
use dfdl_sir::types::{
    AlignmentKind, BinaryBooleanRep, BinaryFloatRep, NodeId, OccursCountKind, SequenceKind,
};

use crate::error::{JitError, JitResult};

/// Mutable cursor and output buffers threaded through `JitRecordLayout::flatten_term`.
struct FlattenState<'a> {
    fields: &'a mut Vec<JitFieldMeta>,
    arrays: &'a mut Vec<JitArrayMeta>,
    branches: &'a mut Vec<JitBranchLayout>,
    wire_bit_cursor: &'a mut usize,
    dst_byte_cursor: &'a mut usize,
    record_fill_byte: &'a mut Option<u8>,
}

/// Maximum record or wire size (16 MiB) accepted by the JIT compiler.
///
/// Bounding both `record_size` and `min_wire_bytes` to `16 * 1024 * 1024` bytes guarantees that
/// all byte offsets—as well as bit-level upper bounds (`16 MiB * 8 = 128 Mbits`)—fit strictly
/// inside signed 32-bit `i32` (`i32::MAX`) and prevents Cranelift `Offset32` wraparound during
/// load/store address generation.
pub const MAX_JIT_RECORD_BYTES: usize = 16 * 1024 * 1024;

/// Maximum fixed scalar array occurrence count accepted by the JIT compiler.
///
/// Limits `occursCountKind="fixed"` / `"implicit"` scalar arrays to 65,536 elements so layout
/// validation, loop-ineligible field unrolling, and destination buffer sizing stay bounded.
///
/// # Normative References
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind`)
pub const MAX_JIT_ARRAY_ELEMENTS: usize = 65_536;
/// Maximum fixed complex array occurrence count unrolled in a JIT layout.
///
/// Unlike loop-eligible scalar arrays, fixed-count complex arrays are statically unrolled into
/// indexed scalar fields (`name[0].field`, `name[1].field`, ...) during `flatten_term`.
/// Capping complex arrays at 64 occurrences prevents quadratic Cranelift IR growth.
///
/// Maximum total flattened scalar fields permitted in a single JIT layout (including unrolled
/// complex arrays and non-loop scalar arrays) before falling back to the interpreter (`JIT-5`).
pub const MAX_JIT_UNROLLED_FIELDS: usize = 512;

/// # Normative References
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind`)
pub const MAX_JIT_COMPLEX_ARRAY_ELEMENTS: usize = 64;

/// Layout metadata for a single scalar field in a compiled JIT record.
///
/// Captures both the bit-exact wire location (0-based bit offset and bit width) and the
/// byte-aligned destination slot inside the output/input JIT record buffer.
///
/// # Sub-byte Big-Endian Windowing
///
/// When `wire_bit_offset % 8 != 0` or `wire_bit_length % 8 != 0`, Cranelift loads an aligned
/// 64-bit window starting at byte `wire_bit_offset / 8` in big-endian byte order and shifts/masks
/// the target bits:
///
/// ```text
/// Byte:   [ wire_bit_offset / 8 ] ... [ +7 bytes ]  (<= 64 bits total)
///         |<-- bit_in_byte -->|<-- wire_bit_length -->|
/// ```
///
/// # Invariants
/// - `wire_bit_offset` and `wire_bit_length` are measured in bits (0-based from record start).
/// - `dst_offset` and `dst_size` are measured in bytes (0-based from record buffer start).
/// - For choice branch fields, `dst_offset >= 4` so the `[0..4)` discriminant header is preserved.
/// - Sub-byte fields (`wire_bit_offset % 8 != 0` or `wire_bit_length % 8 != 0`) require
///   `byte_order == ByteOrder::BigEndian` and `(wire_bit_offset % 8) + wire_bit_length <= 64`.
/// - `is_signed` governs Cranelift sign-extension (`sext`) vs zero-extension (`uext`) when
///   widening sub-byte or integer values, while `is_float` selects IEEE-754 `f32`/`f64` bitcasts.
///
/// # Normative References
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (Simple Types)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Binary Integers and Bit/Byte Order)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JitFieldMeta {
    /// Element local name, or dot/bracket-qualified path for unrolled complex/array elements
    /// (e.g. `"items[0].value"`).
    pub name: String,
    /// DFDL simple type determining decoding/encoding width and signedness semantics.
    pub simple_type: DfdlSimpleType,
    /// 0-based bit offset of the field content from the start of the wire record (after any
    /// `leadingSkip`, `alignment`, and `initiator`).
    pub wire_bit_offset: usize,
    /// Exact bit width of the field content on the wire (`1..=64` for sub-byte integers and
    /// booleans; multiple of 8 for strings and `hexBinary`).
    pub wire_bit_length: usize,
    /// Static byte order of the field on the wire (`BigEndian` or `LittleEndian`).
    /// Sub-byte fields are restricted to `ByteOrder::BigEndian`.
    pub byte_order: ByteOrder,
    /// 0-based byte offset of the field slot in the destination record buffer, naturally aligned
    /// to `dst_size` for `{1, 2, 4, 8}`-byte scalars or 1-byte aligned for byte slices.
    pub dst_offset: usize,
    /// Storage width in bytes in the destination record buffer (`1`, `2`, `4`, `8`, or exact byte
    /// length for `String` / `HexBinary`).
    pub dst_size: usize,
    /// `true` if the value requires sign extension on decode (`Byte`, `Short`, `Int`, `Long`,
    /// `Float`, `Double`); `false` for unsigned integers, booleans, and raw byte sequences.
    pub is_signed: bool,
    /// `true` for IEEE-754 floating-point fields (`Float` / `Double`); `false` otherwise.
    pub is_float: bool,
}

/// Metadata for a fixed-count scalar array in a compiled JIT layout.
///
/// Represents a contiguous fixed-occurrence array (`1 < count <= MAX_JIT_ARRAY_ELEMENTS`) of a
/// single simple type. Element `i` (`0 <= i < count`) resides at wire bit offset
/// `wire_bit_offset + i * wire_bit_stride` and destination byte offset
/// `dst_base_offset + i * dst_elem_stride`.
///
/// # Loop vs Unrolled Codegen
///
/// When [`JitArrayMeta::is_loop_eligible`] returns `true`, Cranelift emits a compact counted
/// loop directly from this descriptor without materializing per-element [`JitFieldMeta`] rows.
/// Otherwise, `flatten_term` also unrolls each element into `JitRecordLayout::fields` (or
/// `JitBranchLayout::fields`) as `"name[i]"` so scalar decode/encode handles sub-byte bitfields,
/// small counts (`< 4`), or byte-slice copies (`String` / `HexBinary`).
///
/// # Normative References
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays)
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JitArrayMeta {
    /// Element local name (or qualified prefix path inside an unrolled complex element).
    pub name: String,
    /// DFDL simple type shared by every element of the array.
    pub simple_type: DfdlSimpleType,
    /// Fixed occurrence count (`1 < count <= MAX_JIT_ARRAY_ELEMENTS` when produced by schema
    /// lowering; `>= 1` allowed by `validate_array`).
    pub count: usize,
    /// 0-based bit offset of element `0` from the start of the wire record.
    pub wire_bit_offset: usize,
    /// Constant bit stride (`> 0`) between element `i` and element `i + 1` on the wire.
    /// Equal to the element bit width when no per-element padding is present.
    pub wire_bit_stride: usize,
    /// Static wire byte order shared by all elements in the array.
    pub byte_order: ByteOrder,
    /// 0-based byte offset of element `0` in the destination record buffer, aligned to
    /// `dst_elem_stride` when `dst_elem_stride` is `1`, `2`, `4`, or `8`.
    pub dst_base_offset: usize,
    /// Constant byte stride (`> 0`) between consecutive elements in the destination buffer.
    pub dst_elem_stride: usize,
    /// `true` if array elements require signed interpretation / sign extension.
    pub is_signed: bool,
    /// `true` if array elements are IEEE-754 floating-point values (`Float` / `Double`).
    pub is_float: bool,
}

impl JitArrayMeta {
    /// Returns `true` when the array qualifies for a compact Cranelift counted loop instead of
    /// scalar unrolling.
    ///
    /// Loop codegen requires:
    /// - At least 4 elements (`count >= 4`) to amortize loop setup overhead.
    /// - Byte-aligned wire start (`wire_bit_offset % 8 == 0`) so pointer-based byte addressing works.
    /// - Tight packing matching destination stride (`wire_bit_stride == dst_elem_stride * 8`) so
    ///   consecutive wire and destination strides scale identically by loop index.
    /// - Native scalar load/store width (`dst_elem_stride` in `{1, 2, 4, 8}`).
    /// - Non-slice scalar type (excludes `String` and `HexBinary`, which require byte copies).
    ///
    /// # Example Eligibility
    ///
    /// ```text
    /// 8 x xs:int (32-bit, byte-aligned):  count=8, stride=32b == 4B*8 -> loop eligible (true)
    /// 2 x xs:int (32-bit, byte-aligned):  count=2 (< 4)              -> unrolled (false)
    /// 8 x xs:int (12-bit sub-byte):       stride=12b != 4B*8         -> unrolled (false)
    /// 8 x xs:string (4-byte fixed):       SimpleType::String         -> unrolled (false)
    /// ```
    ///
    /// # Returns
    /// `true` if Cranelift can emit a counted loop for this array; `false` if individual element
    /// [`JitFieldMeta`] entries are required.
    #[inline]
    #[must_use]
    pub const fn is_loop_eligible(&self) -> bool {
        self.count >= 4
            && self.wire_bit_offset.is_multiple_of(8)
            && self.wire_bit_stride == self.dst_elem_stride.saturating_mul(8)
            && matches!(self.dst_elem_stride, 1 | 2 | 4 | 8)
            && !matches!(
                self.simple_type,
                DfdlSimpleType::String | DfdlSimpleType::HexBinary
            )
    }
}

/// A single discriminated choice branch in a [`JitRecordLayout`].
///
/// Represents one JIT-eligible branch of a top-level `<xs:choice>` discriminated by a
/// single-byte tag (either a 1-byte `dfdl:choiceBranchKey` or a 1-byte static `dfdl:initiator`)
/// located at a shared byte-aligned `tag_bit_offset` across all branches.
///
/// At runtime, the JIT decoder loads the byte at `tag_bit_offset / 8`, dispatches to the
/// matching branch by comparing against `tag_value`, writes `discriminant` (`u32`) to
/// destination bytes `[0..4)`, and extracts that branch's `fields` and `arrays`. Conversely,
/// the JIT encoder reads `discriminant` from `[0..4)` to select which branch to serialize.
///
/// # Invariants
/// - `tag_value <= 255` and unique among all branches in the parent [`JitRecordLayout`].
/// - `discriminant` is unique across all branches (`0..N` in schema branch order).
/// - `tag_bit_length == 8` and `tag_bit_offset % 8 == 0`, shared across every branch.
/// - `min_wire_bytes >= (tag_bit_offset / 8) + 1` so the tag byte is always readable.
/// - All `fields` and `arrays` start at destination byte offset `>= 4`.
///
/// # Normative References
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
/// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Resolution)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JitBranchLayout {
    /// 0-based schema branch index stored into destination bytes `[0..4)` (`u32`) upon match.
    pub discriminant: u32,
    /// Single-byte discriminator tag value (`0..=255`) expected on the wire (e.g., `b'T' as u64`).
    pub tag_value: u64,
    /// 0-based wire bit offset of the discriminator tag; must be byte-aligned and identical
    /// across every branch in [`JitRecordLayout::choice_branches`].
    pub tag_bit_offset: usize,
    /// Bit width of the discriminator tag on the wire (must be `8` for JIT branch dispatch).
    pub tag_bit_length: usize,
    /// Flattened scalar fields belonging to this branch (all with `dst_offset >= 4`).
    pub fields: Vec<JitFieldMeta>,
    /// Fixed-count scalar arrays belonging to this branch (all with `dst_base_offset >= 4`).
    pub arrays: Vec<JitArrayMeta>,
    /// Minimum wire bytes required to decode or encode this branch (`>= tag_bit_offset / 8 + 1`).
    pub min_wire_bytes: usize,
    /// `true` iff `JitEncoder` must emit `tag_value` as a sequential initiator byte at
    /// `tag_bit_offset`. Always `false` for `dfdlx:lookAhead(0, 8)` choices so `leadingSkip`
    /// fill bytes and loop-eligible arrays at byte 0 are never overwritten (`AUD-H05`).
    pub writes_tag_byte: bool,
}

/// The complete lowered layout of a fixed-format binary record for the JIT compiler.
///
/// Serves as the shared contract between schema lowering (`layout`), Cranelift decode/encode
/// code generation, and runtime infoset materialization:
///
/// 1. **Flat sequence mode** (`choice_branches.is_empty()`): top-level `fields` and `arrays`
///    describe a deterministic sequential layout with static wire and destination offsets.
/// 2. **Discriminated choice mode** (`!choice_branches.is_empty()`): `fields` and `arrays` are
///    empty, and `choice_branches` enumerates the JIT-eligible branches sharing a 1-byte wire tag.
///
/// Both modes target a destination buffer of `record_size` bytes (always rounded up to a
/// multiple of 8) with bytes `[0..4)` reserved for the `u32` choice discriminant. During JIT
/// encoding, `fill_byte` pre-initializes alignment, `leadingSkip`, and inter-field gaps.
///
/// # Invariants
/// - `fields`/`arrays` and `choice_branches` are mutually exclusive.
/// - `record_size` is a multiple of 8 and `<= MAX_JIT_RECORD_BYTES` (16 MiB).
/// - `min_wire_bytes <= MAX_JIT_RECORD_BYTES` and `<= branch.min_wire_bytes` for all branches.
/// - All offsets and spans pass [`JitRecordLayout::validate`] prior to Cranelift codegen.
///
/// # Normative References
/// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (`fillByte`)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
#[derive(Debug, Clone)]
pub struct JitRecordLayout {
    /// Local name of the root complex `<xs:element>` that defines this record.
    pub root_name: String,
    /// Sequential scalar fields when the root is a flat sequence (empty for choice records).
    pub fields: Vec<JitFieldMeta>,
    /// Fixed-count scalar arrays when the root is a flat sequence (empty for choice records).
    pub arrays: Vec<JitArrayMeta>,
    /// Discriminated choice branches when the root sequence contains a top-level `<xs:choice>`.
    pub choice_branches: Vec<JitBranchLayout>,
    /// Total byte size of the destination record buffer, always rounded up to a multiple of 8
    /// and bounded by `MAX_JIT_RECORD_BYTES`.
    pub record_size: usize,
    /// Minimum wire bytes required to parse any valid record (`min` across choice branches, or
    /// `ceil(wire_bit_cursor / 8)` for flat records).
    pub min_wire_bytes: usize,
    /// Uniform `dfdl:fillByte` used to initialize alignment, `leadingSkip`, and gap bytes during
    /// JIT encoding (defaults to `0x00` if no term defines `fillByte`).
    pub fill_byte: u8,
}

impl JitRecordLayout {
    /// Returns `true` when this layout exceeds caller-configured `maxOccursBounds` or
    /// `maxHexBinaryLengthInBytes` limits on any top-level or choice-branch field/array (`AUD-M07`).
    #[must_use]
    pub fn exceeds_runtime_limits(
        &self,
        max_occurs_bounds: Option<usize>,
        max_hex_binary_length_in_bytes: Option<usize>,
    ) -> bool {
        let check_slice = |fields: &[JitFieldMeta], arrays: &[JitArrayMeta]| -> bool {
            let occ_exceeded =
                max_occurs_bounds.is_some_and(|cap| arrays.iter().any(|a| a.count > cap));
            let hex_exceeded = max_hex_binary_length_in_bytes.is_some_and(|cap| {
                fields
                    .iter()
                    .any(|f| f.simple_type == DfdlSimpleType::HexBinary && f.dst_size > cap)
                    || arrays.iter().any(|a| {
                        a.simple_type == DfdlSimpleType::HexBinary && a.dst_elem_stride > cap
                    })
            });
            occ_exceeded || hex_exceeded
        };
        if check_slice(&self.fields, &self.arrays) {
            return true;
        }
        self.choice_branches
            .iter()
            .any(|b| check_slice(&b.fields, &b.arrays))
    }

    /// Returns the maximum wire byte requirement across all branches (or `min_wire_bytes` for
    /// flat sequential records).
    ///
    /// Useful for allocating worst-case encoder output buffers or pre-checking fixed-size buffers
    /// when any choice branch may be selected at runtime.
    ///
    /// # Example
    ///
    /// ```text
    /// Flat record (min_wire_bytes = 12):              max_wire_bytes() == 12
    /// Choice record (branches of 3 and 5 wire bytes): max_wire_bytes() == 5
    /// ```
    ///
    /// # Returns
    /// The largest `min_wire_bytes` among `choice_branches`, or `self.min_wire_bytes` if there
    /// are no choice branches.
    #[must_use]
    pub fn max_wire_bytes(&self) -> usize {
        // Flat sequence layouts have a single deterministic wire length.
        if self.choice_branches.is_empty() {
            self.min_wire_bytes
        } else {
            // Choice layouts take the maximum branch wire requirement as an upper bound.
            self.choice_branches
                .iter()
                .map(|b| b.min_wire_bytes)
                .max()
                .unwrap_or(self.min_wire_bytes)
        }
    }

    /// Computes and validates a JIT record layout from a compiled [`SemanticSchema`].
    ///
    /// Resolves either the explicitly named global/local element or the schema's default root
    /// element, then delegates to [`JitRecordLayout::from_subtree`]. When `root_name_opt` is
    /// `None`, the schema's primary root element (`schema.root_element_id()`) is lowered.
    ///
    /// # Arguments
    /// - `schema`: Semantic schema IR produced by `dfdl-core`.
    /// - `root_name_opt`: Optional local name of the root element; if `None`, uses
    ///   `schema.root_element_id()`.
    ///
    /// # Returns
    /// A validated [`JitRecordLayout`] ready for Cranelift IR generation.
    ///
    /// # Errors
    /// Returns [`JitError::UnsupportedSchema`] if `root_name_opt` is not found in `schema`, or
    /// if the resolved subtree contains constructs requiring the interpreter (dynamic lengths,
    /// variable delimiters, unordered sequences, `outputValueCalc`, etc.).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (Schema Component Model)
    pub fn from_schema(schema: &SemanticSchema, root_name_opt: Option<&str>) -> JitResult<Self> {
        // Resolve the target root NodeId by explicit name or fall back to schema root.
        let root_id = if let Some(name) = root_name_opt {
            // Lookup uses local element name within the compiled semantic term table.
            schema.find_term_by_name(name).ok_or_else(|| {
                JitError::UnsupportedSchema(format!("root element '{name}' not found in schema"))
            })?
        } else {
            // Default to the schema's declared root element.
            schema.root_element_id()
        };
        Self::from_subtree(schema, root_id)
    }

    /// Computes and validates a standalone JIT layout rooted at complex element subtree `root_id`.
    ///
    /// Performs two levels of verification:
    /// 1. Pre-check via `SemanticSchema::check_subtree_capability` for
    ///    `BackendProfile::NativeJitDecoder`.
    /// 2. Recursive lowering via `flatten_term` followed by [`JitRecordLayout::validate`].
    ///
    /// Note that `dst_byte_cursor` begins at `4` even for flat sequence records so destination
    /// slot offsets stay uniformly beyond the `[0..4)` discriminant header across all codegen
    /// paths. For flat records, `min_wire_bytes` is `ceil(wire_bit_cursor / 8)` and `record_size`
    /// is `dst_byte_cursor` rounded up to an 8-byte boundary. For choice records, `min_wire_bytes`
    /// is the minimum across all lowered branches while `record_size` covers the maximum
    /// destination span across all branches.
    ///
    /// # Example Sizing
    ///
    /// ```text
    /// Flat sequence (2 x u32):
    ///   wire_bit_cursor = 64  -> min_wire_bytes = 8
    ///   dst_byte_cursor = 12  -> record_size = 16 (rounded up to 8-byte multiple)
    /// ```
    ///
    /// # Arguments
    /// - `schema`: Semantic schema IR containing `root_id`.
    /// - `root_id`: [`NodeId`] of a `SemanticTermKind::ComplexElement` root.
    ///
    /// # Returns
    /// A fully validated [`JitRecordLayout`] describing the wire and destination buffer layout
    /// for `root_id`.
    ///
    /// # Errors
    /// Returns [`JitError::UnsupportedSchema`] if `root_id` is missing, is not a complex element,
    /// fails the JIT capability gate, uses mixed `fillByte` values, or violates any layout
    /// safety invariant.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Framing and `fillByte`)
    pub fn from_subtree(schema: &SemanticSchema, root_id: NodeId) -> JitResult<Self> {
        // First gate: verify static capability profile before lowering terms.
        // This quickly rejects known-unsupported features (e.g., expressions, layers,
        // variable delimiters) without traversing the entire semantic graph.
        let cap_report = schema.check_subtree_capability(
            root_id,
            dfdl_sir::semantic::BackendProfile::NativeJitDecoder,
        );
        if !cap_report.is_supported() {
            // Surface the diagnostic reason from the capability report for debugging/logging.
            let reason = cap_report.first_reason().map_or_else(
                || "subtree is not JIT-eligible".to_string(),
                |d| format!("{d}"),
            );
            return Err(JitError::UnsupportedSchema(reason));
        }

        // Look up the root term descriptor and require a complex element wrapper.
        let root_term = schema.semantic_term(root_id).ok_or_else(|| {
            JitError::UnsupportedSchema("root term not found in schema".to_string())
        })?;

        // Extract the root complex element's child group (sequence/choice/groupRef).
        // Top-level simple elements and bare model groups cannot serve as JIT record roots.
        let child_id = match &root_term.kind {
            SemanticTermKind::ComplexElement { child_id, .. } => *child_id,
            SemanticTermKind::SimpleElement { .. } => {
                // Standalone simple root elements lack a record wrapper and fall back.
                return Err(JitError::UnsupportedSchema(
                    "root element must be a complex type".to_string(),
                ));
            }
            _ => {
                // Sequences, choices, or groupRefs cannot be passed directly as root_id.
                return Err(JitError::UnsupportedSchema(
                    "root term must be an element".to_string(),
                ));
            }
        };

        // Snapshot root metadata before descending into the child model group.
        let root_name = root_term.name.local_name.clone();
        let root_framing = &root_term.framing;

        // Initialize lowering accumulators; dst_byte_cursor starts at 4 for the u32 discriminant.
        let mut fields = Vec::new();
        let mut arrays = Vec::new();
        let mut branches = Vec::new();
        let mut wire_bit_cursor = 0usize;
        let mut dst_byte_cursor = 4usize; // Reserve 4 bytes for discriminant tag
        let mut record_fill_byte: Option<u8> = None;
        // Seed the record-wide fillByte if the root complex element explicitly defines one.
        if root_framing.fill_byte_defined {
            Self::record_fill_byte(&mut record_fill_byte, root_framing.fill_byte)?;
        }
        // DFDL §12.1: root element leadingSkip and alignment precede its model group content (`JIT-6`).
        if root_framing.leading_skip_bits > 0 {
            wire_bit_cursor = wire_bit_cursor.saturating_add(root_framing.leading_skip_bits);
            Self::record_fill_byte(&mut record_fill_byte, root_framing.fill_byte)?;
        }
        Self::apply_framing_alignment(
            &mut wire_bit_cursor,
            root_framing,
            &root_term.name.local_name,
            &mut record_fill_byte,
        )?;

        let state = FlattenState {
            fields: &mut fields,
            arrays: &mut arrays,
            branches: &mut branches,
            wire_bit_cursor: &mut wire_bit_cursor,
            dst_byte_cursor: &mut dst_byte_cursor,
            record_fill_byte: &mut record_fill_byte,
        };
        // Recursively flatten the root's child model group (sequence/choice/groupRef).
        Self::flatten_term(schema, child_id, state, false, "")?;

        // Compute wire byte requirement and 8-byte-aligned destination record size.
        let (min_wire_bytes, record_size) = if branches.is_empty() {
            // Flat sequence: round wire bits up to bytes via `(bits + 7) / 8`, and round the
            // destination byte cursor up to an 8-byte multiple so Cranelift 64-bit loads/stores
            // and host struct alignment stay well-aligned.
            (
                wire_bit_cursor.saturating_add(7) / 8,
                (dst_byte_cursor.saturating_add(7) / 8).saturating_mul(8),
            )
        } else {
            // Choice record: the minimum wire requirement across all branches is the shortest
            // valid branch, whereas destination buffer sizing must accommodate the largest branch.
            let min_b = branches.iter().map(|b| b.min_wire_bytes).min().unwrap_or(0);
            // Compute the highest destination byte touched by any scalar field in any branch.
            let max_field_dst = branches
                .iter()
                .flat_map(|b| b.fields.iter())
                .map(|f| f.dst_offset.saturating_add(f.dst_size));
            // Compute the highest destination byte touched by any fixed-count array in any branch.
            let max_arr_dst = branches.iter().flat_map(|b| b.arrays.iter()).map(|a| {
                a.dst_base_offset
                    .saturating_add(a.count.saturating_mul(a.dst_elem_stride))
            });
            // Fall back to dst_byte_cursor (4 bytes) if branches contain no fields or arrays.
            let max_dst = max_field_dst
                .chain(max_arr_dst)
                .max()
                .unwrap_or(dst_byte_cursor);
            (min_b, (max_dst.saturating_add(7) / 8).saturating_mul(8))
        };

        // Assemble the layout, defaulting fill_byte to 0x00 when no term specified fillByte.
        let layout = Self {
            root_name,
            fields,
            arrays,
            choice_branches: branches,
            record_size,
            min_wire_bytes,
            fill_byte: record_fill_byte.unwrap_or(0),
        };
        // Final defense-in-depth invariant check before returning to Cranelift codegen.
        layout.validate()?;
        Ok(layout)
    }

    /// Validates all memory-safety and structural invariants on a [`JitRecordLayout`] before JIT codegen.
    ///
    /// Prevents untrusted or manually constructed layouts from triggering out-of-bounds
    /// Cranelift loads/stores, `Offset32` wraparound, discriminant clobbering, or invalid
    /// scalar transfer widths.
    ///
    /// # Invariants Checked
    /// - Global limits: `record_size <= MAX_JIT_RECORD_BYTES` and `min_wire_bytes <= MAX_JIT_RECORD_BYTES`.
    /// - Mode exclusivity: `fields`/`arrays` and `choice_branches` cannot both be non-empty.
    /// - Choice mode: `record_size >= 4`, unique 1-byte tags (`0..=255`), unique `u32`
    ///   discriminants, shared byte-aligned 8-bit `tag_bit_offset`, `i32`-representable tag
    ///   offset, branch `min_wire_bytes` covering the tag byte and `>= self.min_wire_bytes`,
    ///   and all branch fields/arrays starting at `dst_offset >= 4`.
    /// - Flat mode: all fields/arrays validated against `self.min_wire_bytes` and `self.record_size`
    ///   with `min_dst_offset = 0`.
    ///
    /// # Safety & Cranelift Codegen Guarantees
    ///
    /// Although this method is safe Rust, the Cranelift JIT backend emits unchecked raw-pointer
    /// loads and stores relative to the wire and destination buffer base pointers. Passing an
    /// unvalidated [`JitRecordLayout`] can violate memory safety; therefore, every path that
    /// constructs or mutates a layout must pass `validate()` before codegen:
    /// - Every destination offset/end fits in `i32` (`Offset32`) and `[min_dst_offset..record_size]`.
    /// - Every wire byte offset/end fits in `i32` (`Offset32`) and `[0..min_wire_bytes]`.
    /// - No choice branch field or array can write into `[0..4)` (discriminant slot).
    ///
    /// # Errors
    /// Returns [`JitError::UnsupportedSchema`] if any layout invariant is violated.
    pub fn validate(&self) -> JitResult<()> {
        // Enforce 16 MiB cap so Cranelift Offset32 address offsets never wrap around,
        // even when byte counts are multiplied by 8 to obtain bit offsets.
        if self.record_size > MAX_JIT_RECORD_BYTES || self.min_wire_bytes > MAX_JIT_RECORD_BYTES {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT layout exceeds maximum {MAX_JIT_RECORD_BYTES}-byte limit"
            )));
        }
        // Reject hybrid layouts that mix flat top-level fields/arrays with choice branches;
        // Cranelift codegen expects either a flat sequence or a discriminated branch table.
        if (!self.fields.is_empty() || !self.arrays.is_empty()) && !self.choice_branches.is_empty()
        {
            return Err(JitError::UnsupportedSchema(
                "JIT layout cannot mix top-level fields/arrays and choice branches".to_string(),
            ));
        }
        if !self.choice_branches.is_empty() {
            // Choice mode writes the matched u32 discriminant into destination bytes [0..4),
            // so the record buffer must be at least 4 bytes wide.
            if self.record_size < 4 {
                return Err(JitError::UnsupportedSchema(
                    "JIT choice layout requires record_size >= 4 for discriminant".to_string(),
                ));
            }
            // Track seen tags and discriminants to enforce bijective branch dispatch.
            let mut seen_tags: Vec<u64> = Vec::new();
            let mut seen_discs: Vec<u32> = Vec::new();
            let mut expected_tag_bit_offset: Option<usize> = None;

            for branch in &self.choice_branches {
                // JIT branch dispatch loads a single wire byte (0..=255) as the tag.
                if branch.tag_value > 255 {
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT choice tag {} exceeds single-byte range",
                        branch.tag_value
                    )));
                }
                // Tag values must be unique across branches so dispatch is unambiguous.
                if seen_tags.contains(&branch.tag_value) {
                    return Err(JitError::UnsupportedSchema(format!(
                        "duplicate JIT choice tag {}",
                        branch.tag_value
                    )));
                }
                seen_tags.push(branch.tag_value);

                // Discriminants must be unique so decoded records unambiguously identify their branch.
                if seen_discs.contains(&branch.discriminant) {
                    return Err(JitError::UnsupportedSchema(format!(
                        "duplicate JIT choice discriminant {}",
                        branch.discriminant
                    )));
                }
                seen_discs.push(branch.discriminant);

                // Require an 8-bit, byte-aligned tag offset for single-byte load emission.
                if branch.tag_bit_length != 8 || !branch.tag_bit_offset.is_multiple_of(8) {
                    return Err(JitError::UnsupportedSchema(
                        "JIT choice tag must be 8 bits and byte-aligned".to_string(),
                    ));
                }
                // All branches must inspect the exact same wire bit offset for the tag,
                // allowing a single wire load before the dispatch switch.
                match expected_tag_bit_offset {
                    Some(prev) if prev != branch.tag_bit_offset => {
                        return Err(JitError::UnsupportedSchema(
                            "JIT choice branches must share the same tag_bit_offset".to_string(),
                        ));
                    }
                    None => expected_tag_bit_offset = Some(branch.tag_bit_offset),
                    Some(_) => {}
                }

                // Ensure the tag byte offset fits in Cranelift's signed 32-bit Offset32.
                let tag_byte_offset = branch.tag_bit_offset / 8;
                if i32::try_from(tag_byte_offset).is_err() {
                    return Err(JitError::UnsupportedSchema(
                        "JIT choice tag offset overflows i32".to_string(),
                    ));
                }
                // Branch minimum wire length must stay within MAX_JIT_RECORD_BYTES and cover
                // at least the discriminator tag byte at `[tag_byte_offset .. tag_byte_offset + 1)`.
                if branch.min_wire_bytes > MAX_JIT_RECORD_BYTES
                    || branch.min_wire_bytes < tag_byte_offset.saturating_add(1)
                {
                    return Err(JitError::UnsupportedSchema(
                        "JIT choice branch min_wire_bytes must cover its tag byte and stay within limits"
                            .to_string(),
                    ));
                }
                // Record-level min_wire_bytes is the minimum over all branches and cannot
                // exceed any individual branch's minimum wire byte requirement.
                if self.min_wire_bytes > branch.min_wire_bytes {
                    return Err(JitError::UnsupportedSchema(
                        "JIT layout min_wire_bytes exceeds branch min_wire_bytes".to_string(),
                    ));
                }

                // Validate all branch fields and arrays with min_dst_offset = 4 so no
                // branch write can clobber the [0..4) discriminant header.
                for field in &branch.fields {
                    Self::validate_field(field, branch.min_wire_bytes, self.record_size, 4)?;
                }
                for arr in &branch.arrays {
                    Self::validate_array(arr, branch.min_wire_bytes, self.record_size, 4)?;
                }
            }
        } else {
            // Flat sequence mode: validate fields and arrays with min_dst_offset = 0
            // (manually constructed flat layouts are permitted to use offset 0..4).
            for field in &self.fields {
                Self::validate_field(field, self.min_wire_bytes, self.record_size, 0)?;
            }
            for arr in &self.arrays {
                Self::validate_array(arr, self.min_wire_bytes, self.record_size, 0)?;
            }
        }
        Ok(())
    }

    /// Validates wire and destination buffer bounds for a [`JitArrayMeta`] descriptor.
    ///
    /// Ensures non-zero counts and strides, checks for arithmetic overflow when computing total
    /// destination bytes and wire bits, verifies `dst_base_offset >= min_dst_offset`, and
    /// guarantees Cranelift `i32` (`Offset32`) compatibility for base offsets and byte spans.
    ///
    /// # Invariants Checked
    /// - `1 <= arr.count <= MAX_JIT_ARRAY_ELEMENTS`
    /// - `arr.dst_elem_stride > 0` and `arr.wire_bit_stride > 0`
    /// - `arr.dst_base_offset >= min_dst_offset` and `arr.dst_base_offset + total_dst <= record_size`
    /// - `arr.wire_bit_offset + total_bits <= min_wire_bytes * 8`
    /// - `arr.dst_base_offset`, `total_dst`, and `arr.wire_bit_offset / 8` fit in `i32`
    ///
    /// # Arguments
    /// - `arr`: Array metadata descriptor to validate.
    /// - `min_wire_bytes`: Wire buffer size (in bytes) guaranteed available for the enclosing record/branch.
    /// - `record_size`: Total destination record buffer size (in bytes).
    /// - `min_dst_offset`: Minimum permitted destination byte offset (`4` for choice branches, `0` for flat records).
    ///
    /// # Returns
    /// `Ok(())` if all array wire and destination spans are in bounds and `i32`-addressable.
    ///
    /// # Errors
    /// Returns [`JitError::UnsupportedSchema`] if counts, strides, offsets, or computed spans are
    /// invalid, overflow, or exceed `min_wire_bytes` / `record_size`.
    fn validate_array(
        arr: &JitArrayMeta,
        min_wire_bytes: usize,
        record_size: usize,
        min_dst_offset: usize,
    ) -> JitResult<()> {
        // Require a non-empty occurrence count within the JIT scalar array ceiling.
        if arr.count == 0 || arr.count > MAX_JIT_ARRAY_ELEMENTS {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT array '{}' invalid element count {}",
                arr.name, arr.count
            )));
        }
        // Zero strides would alias elements onto the same wire bits or destination bytes.
        if arr.dst_elem_stride == 0 || arr.wire_bit_stride == 0 {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT array '{}' must have non-zero wire/dst strides",
                arr.name
            )));
        }
        // Reject `SimpleType` mismatches against destination stride on manually constructed layouts (`AUD-M13`).
        let stride_ok = match arr.simple_type {
            DfdlSimpleType::Boolean | DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte => {
                arr.dst_elem_stride == 1
            }
            DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => arr.dst_elem_stride == 2,
            DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt | DfdlSimpleType::Float => {
                arr.dst_elem_stride == 4
            }
            DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong | DfdlSimpleType::Double => {
                arr.dst_elem_stride == 8
            }
            _ => true,
        };
        if !stride_ok {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT array '{}' dst_elem_stride {} incompatible with simple_type {:?}",
                arr.name, arr.dst_elem_stride, arr.simple_type
            )));
        }
        // Protect the 4-byte discriminant header in choice layouts.
        if arr.dst_base_offset < min_dst_offset {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT array '{}' dst_base_offset {} overlaps reserved header",
                arr.name, arr.dst_base_offset
            )));
        }
        // Compute destination span `[dst_base_offset .. dst_end)` with checked arithmetic
        // so malformed manually constructed arrays cannot wrap around `usize`.
        let total_dst = arr.count.checked_mul(arr.dst_elem_stride).ok_or_else(|| {
            JitError::UnsupportedSchema("JIT array dst size overflow".to_string())
        })?;
        let dst_end = arr
            .dst_base_offset
            .checked_add(total_dst)
            .ok_or_else(|| JitError::UnsupportedSchema("JIT array dst end overflow".to_string()))?;
        // Verify destination span fits inside record_size and Cranelift i32 Offset32 displacements.
        if dst_end > record_size
            || i32::try_from(arr.dst_base_offset).is_err()
            || i32::try_from(total_dst).is_err()
        {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT array '{}' dst range [{}..{}) exceeds record_size {}",
                arr.name, arr.dst_base_offset, dst_end, record_size
            )));
        }
        // Compute wire bit span `[wire_bit_offset .. bit_end)` and verify against wire_bits_limit;
        // every element access (including element `count - 1`) must remain in bounds.
        let total_bits = arr.count.checked_mul(arr.wire_bit_stride).ok_or_else(|| {
            JitError::UnsupportedSchema("JIT array bit length overflow".to_string())
        })?;
        let bit_end = arr.wire_bit_offset.checked_add(total_bits).ok_or_else(|| {
            JitError::UnsupportedSchema("JIT array wire bit end overflow".to_string())
        })?;
        let wire_bits_limit = min_wire_bytes
            .checked_mul(8)
            .ok_or_else(|| JitError::UnsupportedSchema("wire bit limit overflow".to_string()))?;
        // Ensure starting wire byte index fits in i32 for Cranelift base+offset addressing.
        let start_byte = arr.wire_bit_offset / 8;
        if bit_end > wire_bits_limit || i32::try_from(start_byte).is_err() {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT array '{}' wire bit range [{}..{}) exceeds min_wire_bytes {} ({} bits)",
                arr.name, arr.wire_bit_offset, bit_end, min_wire_bytes, wire_bits_limit
            )));
        }
        Ok(())
    }

    /// Validates wire bounds, destination bounds, alignment, and type-specific width rules for
    /// a single [`JitFieldMeta`] descriptor.
    ///
    /// Enforces:
    /// - Destination range `[dst_offset .. dst_offset + dst_size)` within `[min_dst_offset .. record_size]`
    ///   and representable as `i32`.
    /// - Wire bit range `[wire_bit_offset .. wire_bit_offset + wire_bit_length)` within
    ///   `wire_bytes * 8` bits, with byte offset representable as `i32`.
    /// - Per-`DfdlSimpleType` constraints:
    ///   - `Boolean`: `dst_size == 1`, non-float, `1..=64` wire bits; byte-aligned widths in
    ///     `{8, 16, 32, 64}`; sub-byte widths must be `BigEndian` with `(bit_off % 8) + len <= 64`.
    ///   - Integers (`Byte`..`UnsignedLong`): `dst_size` matching natural width (`1 | 2 | 4 | 8`),
    ///     non-float, `1..=max_bits`; byte-aligned widths must equal `max_bits`; sub-byte widths
    ///     must be `BigEndian` with `(bit_off % 8) + len <= 64`.
    ///   - `Float` / `Double`: byte-aligned 32-bit (`dst_size == 4`) / 64-bit (`dst_size == 8`).
    ///   - `String` / `HexBinary`: byte-aligned, `dst_size == wire_bit_length / 8`, unsigned, non-float.
    ///
    /// # Arguments
    /// - `field`: Field metadata descriptor to validate.
    /// - `wire_bytes`: Available wire bytes for the enclosing record or choice branch.
    /// - `record_size`: Total destination record buffer size in bytes.
    /// - `min_dst_offset`: Minimum permitted destination byte offset (`4` for choice branches, `0` for flat records).
    ///
    /// # Returns
    /// `Ok(())` if all bounds, alignment, and type-width checks pass.
    ///
    /// # Errors
    /// Returns [`JitError::UnsupportedSchema`] if any bounds, alignment, width, or type invariant fails.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers)
    /// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary Floats)
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary Booleans)
    fn validate_field(
        field: &JitFieldMeta,
        wire_bytes: usize,
        record_size: usize,
        min_dst_offset: usize,
    ) -> JitResult<()> {
        // Ensure destination slot does not overlap reserved choice discriminant bytes.
        if field.dst_offset < min_dst_offset {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT field '{}' dst_offset {} below minimum {}",
                field.name, field.dst_offset, min_dst_offset
            )));
        }
        // Check destination range for usize overflow and Cranelift i32 Offset32 compatibility;
        // both start and end offsets must fit in i32 for base+offset memory operands.
        let Some(end_dst) = field.dst_offset.checked_add(field.dst_size) else {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT field '{}' destination range overflows",
                field.name
            )));
        };
        if end_dst > record_size
            || i32::try_from(field.dst_offset).is_err()
            || i32::try_from(end_dst).is_err()
        {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT field '{}' destination range [{}..{}) out of bounds for record_size {}",
                field.name, field.dst_offset, end_dst, record_size
            )));
        }

        // Check wire bit range for overflow and verify ceil(end_bit / 8) <= wire_bytes.
        // Using `div_ceil(8)` ensures partial trailing bytes are counted toward wire_bytes.
        let Some(end_bit) = field.wire_bit_offset.checked_add(field.wire_bit_length) else {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT field '{}' wire bit range overflows",
                field.name
            )));
        };
        // Round end_bit up to the enclosing byte boundary via `div_ceil(8)`.
        let end_wire_byte = end_bit.div_ceil(8);
        // Ensure wire byte accesses fit within wire_bytes and Cranelift's signed i32 offset range.
        if end_wire_byte > wire_bytes
            || i32::try_from(field.wire_bit_offset / 8).is_err()
            || i32::try_from(wire_bytes).is_err()
        {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT field '{}' wire range [{}..{}) bits out of bounds for {} wire bytes",
                field.name, field.wire_bit_offset, end_bit, wire_bytes
            )));
        }

        // Byte-aligned fields have both an 8-bit aligned start offset and an 8-bit multiple width;
        // any field failing either check is treated as a sub-byte big-endian bitfield.
        let is_byte_aligned =
            field.wire_bit_offset.is_multiple_of(8) && field.wire_bit_length.is_multiple_of(8);

        // Validate storage size, wire bit width, and endianness per DFDL simple type.
        match field.simple_type {
            DfdlSimpleType::Boolean => {
                // Booleans always materialize as 1 byte (0 or 1) in the destination buffer,
                // never as a multi-byte integer or floating-point value.
                if field.dst_size != 1 || field.is_float {
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT boolean field '{}' invalid dst storage",
                        field.name
                    )));
                }
                // Wire bit width for binary boolean must be within 1..=64 bits.
                if field.wire_bit_length == 0 || field.wire_bit_length > 64 {
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT boolean field '{}' bit length {} out of range",
                        field.name, field.wire_bit_length
                    )));
                }
                if is_byte_aligned {
                    // Byte-aligned booleans must match native Cranelift load widths (1, 2, 4, 8 bytes);
                    // odd byte counts like 24-bit booleans are not emitted as byte-aligned loads.
                    if !matches!(field.wire_bit_length, 8 | 16 | 32 | 64) {
                        return Err(JitError::UnsupportedSchema(format!(
                            "JIT byte-aligned boolean field '{}' invalid width {}",
                            field.name, field.wire_bit_length
                        )));
                    }
                } else if (field.wire_bit_offset % 8).saturating_add(field.wire_bit_length) > 64
                    || field.byte_order != ByteOrder::BigEndian
                {
                    // Sub-byte bitfield extraction loads a single u64 window in big-endian order
                    // starting at `wire_bit_offset / 8`; spans crossing past 64 bits are unsupported.
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT sub-byte boolean field '{}' unsupported span or byte order",
                        field.name
                    )));
                }
            }
            DfdlSimpleType::Byte
            | DfdlSimpleType::UnsignedByte
            | DfdlSimpleType::Short
            | DfdlSimpleType::UnsignedShort
            | DfdlSimpleType::Int
            | DfdlSimpleType::UnsignedInt
            | DfdlSimpleType::Long
            | DfdlSimpleType::UnsignedLong => {
                // Map each DFDL binary integer simple type to its fixed C-ABI destination size.
                let expected_dst_size = match field.simple_type {
                    DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte => 1,
                    DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => 2,
                    DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt => 4,
                    DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong => 8,
                    _ => 0,
                };
                // Verify destination slot matches natural width and is not tagged as float.
                if field.dst_size != expected_dst_size || field.is_float {
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT integer field '{}' dst_size {} != expected {}",
                        field.name, field.dst_size, expected_dst_size
                    )));
                }
                // Wire bit width must be at least 1 bit and cannot exceed destination integer capacity.
                let max_bits = expected_dst_size.saturating_mul(8);
                if field.wire_bit_length == 0 || field.wire_bit_length > max_bits {
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT integer field '{}' wire_bit_length {} out of range 1..={}",
                        field.name, field.wire_bit_length, max_bits
                    )));
                }
                if is_byte_aligned {
                    // Byte-aligned integers must occupy the full natural byte width (no 24-bit etc. yet).
                    if field.wire_bit_length != max_bits {
                        return Err(JitError::UnsupportedSchema(format!(
                            "JIT byte-aligned integer field '{}' width {} != {}",
                            field.name, field.wire_bit_length, max_bits
                        )));
                    }
                } else if (field.wire_bit_offset % 8).saturating_add(field.wire_bit_length) > 64
                    || field.byte_order != ByteOrder::BigEndian
                {
                    // Sub-byte integers require BigEndian MSBF and must fit inside an aligned 64-bit window.
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT sub-byte integer field '{}' unsupported span or byte order",
                        field.name
                    )));
                }
            }
            DfdlSimpleType::Float => {
                // IEEE-754 single precision: strictly 32-bit, byte-aligned, stored in 4 bytes.
                if field.dst_size != 4
                    || field.wire_bit_length != 32
                    || !field.wire_bit_offset.is_multiple_of(8)
                {
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT float field '{}' requires 32-bit byte-aligned layout",
                        field.name
                    )));
                }
            }
            DfdlSimpleType::Double => {
                // IEEE-754 double precision: strictly 64-bit, byte-aligned, stored in 8 bytes.
                if field.dst_size != 8
                    || field.wire_bit_length != 64
                    || !field.wire_bit_offset.is_multiple_of(8)
                {
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT double field '{}' requires 64-bit byte-aligned layout",
                        field.name
                    )));
                }
            }
            DfdlSimpleType::String | DfdlSimpleType::HexBinary => {
                // Fixed-length raw strings and hexBinary require exact byte-copy semantics
                // with unsigned, non-float metadata and 1:1 wire-to-destination byte width.
                if !is_byte_aligned
                    || field.dst_size != field.wire_bit_length / 8
                    || field.is_float
                    || field.is_signed
                {
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT raw/string field '{}' must be byte-aligned with dst_size == wire_bit_length / 8",
                        field.name
                    )));
                }
            }
            _ => {
                // Decimal, BigInteger, Date/Time, and other complex simple types are rejected.
                return Err(JitError::UnsupportedSchema(format!(
                    "JIT field '{}' uses unsupported simple type {:?}",
                    field.name, field.simple_type
                )));
            }
        }

        Ok(())
    }

    /// Records the `dfdl:fillByte` used for a record and rejects conflicting `fillByte` values.
    ///
    /// The JIT encoder pre-fills gap/alignment/skip regions using a single record-wide
    /// `fill_byte`. If two terms in the same JIT layout require distinct fill bytes, lowering
    /// aborts so the interpreter can handle per-term fill bytes accurately.
    ///
    /// # Arguments
    /// - `slot`: Accumulator holding `None` until the first `fillByte` is observed, or `Some(byte)`.
    /// - `fill_byte`: Fill byte value from the current term's [`FramingPlan`].
    ///
    /// # Returns
    /// `Ok(())` when `slot` was empty (latched to `Some(fill_byte)`) or already matched `fill_byte`.
    ///
    /// # Errors
    /// Returns [`JitError::UnsupportedSchema`] if `slot` already contains a different byte value.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (`fillByte`)
    fn record_fill_byte(slot: &mut Option<u8>, fill_byte: u8) -> JitResult<()> {
        if let Some(prev) = *slot {
            // Reject heterogeneous fillByte values within the same JIT record.
            if prev != fill_byte {
                return Err(JitError::UnsupportedSchema(
                    "mixed fillByte values require interpreter".to_string(),
                ));
            }
        } else {
            // Latch the first observed fillByte for the entire record.
            *slot = Some(fill_byte);
        }
        Ok(())
    }

    /// Applies DFDL framing alignment to `wire_bit_cursor` according to `framing.alignment_kind`.
    ///
    /// - When `framing.alignment_bits <= 1`, no alignment padding is needed and `Ok(false)` is returned.
    /// - Under `AlignmentKind::Manual`, verifies that `wire_bit_cursor` is already aligned; if not,
    ///   returns [`JitError::UnsupportedSchema`] (the JIT does not perform runtime manual-alignment checks).
    /// - Under `AlignmentKind::Automatic`, advances `wire_bit_cursor` by `alignment_pad_bits` and,
    ///   if any padding bits were inserted (`pad > 0`), records `framing.fill_byte`.
    ///
    /// # Arguments
    /// - `wire_bit_cursor`: Current 0-based wire bit offset, updated in place when padding is inserted.
    /// - `framing`: [`FramingPlan`] carrying `alignment_bits`, `alignment_kind`, and `fill_byte`.
    /// - `label`: Term name used in diagnostic error messages.
    /// - `record_fill_byte`: Record-wide `fillByte` accumulator updated when automatic padding is added.
    ///
    /// # Returns
    /// `Ok(true)` if non-zero automatic alignment padding was inserted, `Ok(false)` otherwise.
    ///
    /// # Errors
    /// Returns [`JitError::UnsupportedSchema`] if `AlignmentKind::Manual` sees an unaligned cursor
    /// or if inserting automatic padding introduces a conflicting `fillByte`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Alignment)
    fn apply_framing_alignment(
        wire_bit_cursor: &mut usize,
        framing: &FramingPlan,
        label: &str,
        record_fill_byte: &mut Option<u8>,
    ) -> JitResult<bool> {
        // 1-bit (or 0-bit) alignment is a no-op at every bit position.
        if framing.alignment_bits <= 1 {
            return Ok(false);
        }
        match framing.alignment_kind {
            AlignmentKind::Manual => {
                // Manual alignment asserts the wire bit cursor is already at a multiple of
                // `alignment_bits` without inserting implicit padding; if unaligned, defer to
                // the interpreter (which raises/handles schema-defined manual alignment errors).
                if !framing.is_aligned(*wire_bit_cursor) {
                    return Err(JitError::UnsupportedSchema(format!(
                        "term '{label}' uses alignmentKind='manual' with unaligned cursor (requires interpreter)"
                    )));
                }
                Ok(false)
            }
            AlignmentKind::Automatic => {
                // Automatic alignment inserts `alignment_pad_bits` fill bits to reach the next
                // boundary and records `framing.fill_byte` if any padding was actually emitted.
                let pad = framing.alignment_pad_bits(*wire_bit_cursor);
                if pad > 0 {
                    // Advance wire cursor past the implicit alignment gap.
                    *wire_bit_cursor = wire_bit_cursor.saturating_add(pad);
                    Self::record_fill_byte(record_fill_byte, framing.fill_byte)?;
                    Ok(true)
                } else {
                    // Already aligned: zero padding inserted, so fill_byte need not be recorded.
                    Ok(false)
                }
            }
        }
    }

    /// Recursively lowers a [`SemanticSchema`] term (`Sequence`, `SimpleElement`, `ComplexElement`,
    /// `Choice`, or `GroupRef`) into flat wire/destination descriptors.
    ///
    /// Advances `wire_bit_cursor` (0-based bit offset) and `dst_byte_cursor` (0-based byte
    /// offset) in DFDL document order, enforcing JIT eligibility constraints at every node:
    /// - **Sequence**: enforces `SequenceKind::Ordered`, applies sequence alignment, rejects
    ///   members after a `Choice`, and lowers each member recursively.
    /// - **SimpleElement**: checks occurrence, framing (`leadingSkip -> alignment -> initiator`),
    ///   physical codec compatibility, sub-byte window limits, and destination alignment before
    ///   emitting a [`JitFieldMeta`] or [`JitArrayMeta`] (unrolling ineligible arrays to `fields`).
    /// - **ComplexElement**: either unrolls fixed-count arrays (`<= MAX_JIT_COMPLEX_ARRAY_ELEMENTS`)
    ///   with indexed `"name[i]."` prefixes or descends directly for singletons.
    /// - **Choice**: validates 1-byte tag dispatch without `choiceDispatchKey`/`choiceLength`,
    ///   lowers each eligible branch from the shared entry cursors, and records [`JitBranchLayout`].
    /// - **GroupRef**: skips framing for transparent group references (`ultimate_target`) or
    ///   applies group framing alignment before descending into `immediate_target`.
    ///
    /// # Arguments
    /// - `schema`: Compiled semantic schema IR.
    /// - `node_id`: [`NodeId`] of the current term to lower.
    /// - `fields`: Accumulator for flattened scalar fields (including unrolled complex/array elements).
    /// - `arrays`: Accumulator for fixed-count scalar array descriptors.
    /// - `branches`: Accumulator for top-level choice branch layouts (must remain empty for flat sequences).
    /// - `wire_bit_cursor`: Running 0-based bit offset in the wire stream.
    /// - `dst_byte_cursor`: Running 0-based byte offset in the destination record buffer.
    /// - `is_choice_branch_root`: `true` only for the immediate root term of a choice branch,
    ///   permitting a single-byte static `dfdl:initiator` tag.
    /// - `record_fill_byte`: Record-wide `dfdl:fillByte` accumulator; rejects heterogeneous values.
    /// - `name_prefix`: Qualified prefix accumulated across unrolled complex arrays (e.g. `"items[0]."`).
    ///
    /// # Returns
    /// `Ok(())` when `node_id` and all lowered descendants satisfy JIT layout constraints.
    ///
    /// # Errors
    /// Returns [`JitError::UnsupportedSchema`] if `node_id` is missing or requires interpreter
    /// semantics (unordered sequence, nillable, dynamic length, `outputValueCalc`, non-MSBF
    /// `bitOrder`, dynamic `byteOrder`, nested choices, sibling fields around a choice, or
    /// unsupported simple codecs).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Framing Order)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers)
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (`sequenceKind`)
    /// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Resolution)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind`)
    fn flatten_term(
        schema: &SemanticSchema,
        node_id: NodeId,
        state: FlattenState<'_>,
        is_choice_branch_root: bool,
        name_prefix: &str,
    ) -> JitResult<()> {
        let FlattenState {
            fields,
            arrays,
            branches,
            wire_bit_cursor,
            dst_byte_cursor,
            record_fill_byte,
        } = state;
        // Fetch semantic term node from schema graph.
        let term = schema.semantic_term(node_id).ok_or_else(|| {
            JitError::UnsupportedSchema("node not found in schema graph".to_string())
        })?;
        let analysis = &term.analysis;
        let framing = &term.framing;

        // Enforce uniform fillByte across every term that explicitly specifies one.
        if framing.fill_byte_defined {
            Self::record_fill_byte(record_fill_byte, framing.fill_byte)?;
        }

        match &term.kind {
            SemanticTermKind::Sequence(seq_plan) => {
                // Only deterministic ordered sequences can be lowered to static offsets;
                // unordered sequences require backtracking/tag matching in the interpreter.
                if seq_plan.kind != SequenceKind::Ordered {
                    return Err(JitError::UnsupportedSchema(
                        "sequenceKind='unordered' requires interpreter".to_string(),
                    ));
                }
                // Apply sequence-level framing alignment before visiting member terms.
                Self::apply_framing_alignment(
                    wire_bit_cursor,
                    framing,
                    "sequence",
                    record_fill_byte,
                )?;
                // Flatten each sequence member sequentially in schema declaration order.
                for mp in &seq_plan.members {
                    // Choices must terminate the top-level layout because branch wire lengths diverge,
                    // making any subsequent sibling field offset branch-dependent.
                    if !branches.is_empty() {
                        return Err(JitError::UnsupportedSchema(
                            "fields after choice require interpreter".to_string(),
                        ));
                    }
                    // Member elements inside a sequence are not direct choice branch roots.
                    Self::flatten_term(
                        schema,
                        mp.member_id,
                        FlattenState {
                            fields,
                            arrays,
                            branches,
                            wire_bit_cursor,
                            dst_byte_cursor,
                            record_fill_byte,
                        },
                        false,
                        name_prefix,
                    )?;
                }
                Ok(())
            }
            SemanticTermKind::SimpleElement {
                is_nillable,
                occurrence,
                ..
            }
            | SemanticTermKind::ComplexElement {
                is_nillable,
                occurrence,
                ..
            } => {
                let elem_name = term.name.local_name.as_str();
                let is_complex = matches!(term.kind, SemanticTermKind::ComplexElement { .. });
                // Restrict occurrences to non-nillable singletons (min=max=1) or fixed-count
                // arrays (min=max>1) under OccursCountKind::Fixed or Implicit within ceiling.
                let fixed_array_count: Option<usize> = if *is_nillable {
                    // Nillable elements require nilValue scanning/indicators in the interpreter.
                    None
                } else if occurrence.min_occurs == 1 && occurrence.max_occurs == Some(1) {
                    // Required singleton occurrence.
                    Some(1)
                } else if occurrence.min_occurs > 1
                    && occurrence.max_occurs == Some(occurrence.min_occurs)
                    && matches!(
                        occurrence.occurs_count_kind,
                        OccursCountKind::Fixed | OccursCountKind::Implicit
                    )
                    && occurrence.min_occurs <= MAX_JIT_ARRAY_ELEMENTS
                {
                    // Static fixed-count array eligible for JIT loop or unrolled lowering.
                    Some(occurrence.min_occurs)
                } else {
                    // Optional (0..1), unbounded, expression-counted, or oversized arrays fall back.
                    None
                };
                // Reject non-fixed / expression-counted / optional occurrences.
                let count: usize = fixed_array_count.ok_or_else(|| {
                    JitError::UnsupportedSchema(format!(
                        "element '{}' requires single or fixed-count non-nillable occurrence (requires interpreter)",
                        elem_name
                    ))
                })?;
                // Elements using dfdl:outputValueCalc depend on runtime XPath evaluation
                // during serialization and cannot be lowered to static JIT slots.
                if analysis
                    .local_effects
                    .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC)
                {
                    return Err(JitError::UnsupportedSchema(format!(
                        "element '{}' uses calculated values (requires interpreter)",
                        elem_name
                    )));
                }
                // JIT bitfield extraction assumes mostSignificantBitFirst bit ordering;
                // leastSignificantBitFirst alters bit-slice masks and byte boundaries.
                if framing.bit_order != BitOrder::MostSignificantBitFirst {
                    return Err(JitError::UnsupportedSchema(format!(
                        "element '{}' uses non-MSBF bitOrder (requires interpreter)",
                        elem_name
                    )));
                }
                // Delimited, patterned, or expression-sized content boundaries require dynamic
                // scanning in the interpreter; only static/implicit boundaries qualify for JIT.
                if !matches!(
                    framing.content_boundary,
                    ContentBoundary::FixedBits(_)
                        | ContentBoundary::FixedChars(_)
                        | ContentBoundary::ExplicitUnspecified
                        | ContentBoundary::Implicit
                ) {
                    return Err(JitError::UnsupportedSchema(format!(
                        "element '{}' uses non-fixed lengthKind {:?} (requires interpreter)",
                        elem_name, framing.length_kind
                    )));
                }
                // Initiators are only supported as a 1-byte static tag on a choice branch root;
                // all other initiator delimiters (multi-byte, dynamic, or non-choice) fall back.
                let init_ok = match framing.initiator {
                    DelimiterKind::None => true,
                    DelimiterKind::Static(sd_id) => {
                        // Singleton branch root with a 1-byte static initiator acts as branch tag.
                        count == 1
                            && is_choice_branch_root
                            && schema
                                .static_delim(sd_id)
                                .is_some_and(|sd| sd.raw.len() == 1)
                    }
                    DelimiterKind::Dynamic => false,
                };
                if !init_ok {
                    return Err(JitError::UnsupportedSchema(format!(
                        "element '{}' uses initiator framing (requires interpreter)",
                        elem_name
                    )));
                }

                // Qualify field name with any enclosing unrolled complex array prefix
                // (e.g., `"records[0]."` + `"id"` -> `"records[0].id"`).
                let full_name = if name_prefix.is_empty() {
                    term.name.local_name.clone()
                } else {
                    format!("{name_prefix}{elem_name}")
                };

                if count > 1 {
                    // Choice branch roots cannot themselves be arrays without a wrapper element,
                    // because the branch discriminator applies once at the branch entry point.
                    if is_choice_branch_root {
                        return Err(JitError::UnsupportedSchema(format!(
                            "fixed array '{}' directly as choice branch root requires interpreter",
                            elem_name
                        )));
                    }
                    if let SemanticTermKind::ComplexElement { child_id, .. } = &term.kind {
                        // Unroll fixed-count complex arrays up to MAX_JIT_COMPLEX_ARRAY_ELEMENTS
                        // so nested fields become indexed flat scalar entries (`name[i].child`).
                        if count > MAX_JIT_COMPLEX_ARRAY_ELEMENTS {
                            return Err(JitError::UnsupportedSchema(format!(
                                "complex array '{}' count {} exceeds {} limit (requires interpreter)",
                                elem_name, count, MAX_JIT_COMPLEX_ARRAY_ELEMENTS
                            )));
                        }
                        // Guard against exponential unrolling of nested complex arrays (`JIT-5`).
                        if fields.len() >= MAX_JIT_UNROLLED_FIELDS {
                            return Err(JitError::UnsupportedSchema(format!(
                                "unrolled JIT field count exceeds {} limit (requires interpreter)",
                                MAX_JIT_UNROLLED_FIELDS
                            )));
                        }
                        for i in 0..count {
                            if fields.len() >= MAX_JIT_UNROLLED_FIELDS {
                                return Err(JitError::UnsupportedSchema(format!(
                                    "unrolled JIT field count exceeds {} limit (requires interpreter)",
                                    MAX_JIT_UNROLLED_FIELDS
                                )));
                            }
                            // Apply per-occurrence leadingSkip and alignment before descending into children.
                            if framing.leading_skip_bits > 0 {
                                *wire_bit_cursor =
                                    wire_bit_cursor.saturating_add(framing.leading_skip_bits);
                                Self::record_fill_byte(record_fill_byte, framing.fill_byte)?;
                            }
                            // Align each occurrence independently in case child total width is not aligned.
                            Self::apply_framing_alignment(
                                wire_bit_cursor,
                                framing,
                                elem_name,
                                record_fill_byte,
                            )?;
                            // Build indexed prefix so each unrolled occurrence has distinct field names.
                            let child_prefix = format!("{full_name}[{i}].");
                            Self::flatten_term(
                                schema,
                                *child_id,
                                FlattenState {
                                    fields,
                                    arrays,
                                    branches,
                                    wire_bit_cursor,
                                    dst_byte_cursor,
                                    record_fill_byte,
                                },
                                false,
                                &child_prefix,
                            )?;
                        }
                        // All `count` complex occurrences are now lowered; return early.
                        return Ok(());
                    }
                    // Scalar arrays with per-element leadingSkip have non-uniform strides across loops,
                    // preventing contiguous JitArrayMeta stride representation.
                    if framing.leading_skip_bits > 0 && !is_complex {
                        return Err(JitError::UnsupportedSchema(format!(
                            "array '{}' with leadingSkip requires interpreter",
                            elem_name
                        )));
                    }
                }

                // DFDL §12.1 framing order for scalar / single occurrence: leadingSkip -> alignment -> initiator.
                if framing.leading_skip_bits > 0 {
                    // Advance past leadingSkip bits and record fillByte for encoder gap initialization.
                    *wire_bit_cursor = wire_bit_cursor.saturating_add(framing.leading_skip_bits);
                    Self::record_fill_byte(record_fill_byte, framing.fill_byte)?;
                }

                // Apply element-level alignment after leadingSkip and before any initiator.
                Self::apply_framing_alignment(
                    wire_bit_cursor,
                    framing,
                    elem_name,
                    record_fill_byte,
                )?;

                // Advance wire cursor past the 1-byte static choice-branch initiator if present;
                // the initiator byte acts as the branch discriminator tag checked before field reads.
                if let DelimiterKind::Static(sd_id) = framing.initiator {
                    let byte_len = schema.static_delim(sd_id).map_or(0, |sd| sd.raw.len());
                    *wire_bit_cursor = wire_bit_cursor.saturating_add(byte_len.saturating_mul(8));
                }

                match &term.kind {
                    SemanticTermKind::SimpleElement {
                        simple_type: st,
                        codec,
                        ..
                    } => {
                        // Extract static wire bit length and byte order from the physical codec plan.
                        let (bit_len, wire_byte_order) = match codec {
                            PhysicalCodecPlan::BinaryStandardInt {
                                implicit_bits,
                                explicit_bits,
                                dynamic_length,
                                byte_order,
                                bit_order,
                                ..
                            } => {
                                // Reject expression-driven or delimited integer lengths.
                                if *dynamic_length {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "element '{}' uses non-fixed binary integer length (requires interpreter)",
                                        elem_name
                                    )));
                                }
                                // Reject leastSignificantBitFirst integer layouts.
                                if *bit_order != BitOrder::MostSignificantBitFirst {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "element '{}' uses non-MSBF bitOrder (requires interpreter)",
                                        elem_name
                                    )));
                                }
                                // Reject XPath-computed runtime byteOrder expressions.
                                let RuntimeValue::Static(bo) = *byte_order else {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "element '{}' uses dynamic byteOrder expression (requires interpreter)",
                                        elem_name
                                    )));
                                };
                                // Explicit bit length overrides the schema type's implicit width.
                                (explicit_bits.unwrap_or(*implicit_bits as usize), bo)
                            }
                            PhysicalCodecPlan::BinaryFloat {
                                is_double,
                                float_rep,
                                explicit_bits,
                                dynamic_length,
                                byte_order,
                                bit_order,
                            } => {
                                // Reject expression-driven float lengths.
                                if *dynamic_length {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "element '{}' uses non-fixed float length (requires interpreter)",
                                        elem_name
                                    )));
                                }
                                // Only IEEE-754 floats map directly to Cranelift f32/f64 values;
                                // IBM 390 / VAX floating representations require the interpreter.
                                if !matches!(float_rep, RuntimeValue::Static(BinaryFloatRep::Ieee))
                                {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "element '{}' uses non-IEEE binaryFloatRep (requires interpreter)",
                                        elem_name
                                    )));
                                }
                                // Reject non-MSBF bitOrder on floating-point wire bytes.
                                if *bit_order != BitOrder::MostSignificantBitFirst {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "element '{}' uses non-MSBF bitOrder (requires interpreter)",
                                        elem_name
                                    )));
                                }
                                // Require static BigEndian or LittleEndian byteOrder.
                                let RuntimeValue::Static(bo) = *byte_order else {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "element '{}' uses dynamic byteOrder expression (requires interpreter)",
                                        elem_name
                                    )));
                                };
                                // Default implicit widths: 64 bits for xs:double, 32 bits for xs:float.
                                (
                                    explicit_bits.unwrap_or(if *is_double { 64 } else { 32 }),
                                    bo,
                                )
                            }
                            PhysicalCodecPlan::BinaryBoolean {
                                true_rep,
                                false_rep,
                                explicit_bits,
                                dynamic_length,
                                byte_order,
                                bit_order,
                            } => {
                                // Require `falseRep=0` and empty/unspecified `trueRep` so Cranelift's
                                // `val != 0` decode and all-1s (`!0 & mask`) encode match §13.10 (`JIT-3`).
                                let valid_true = matches!(
                                    true_rep,
                                    BinaryBooleanRep::NotSpecified | BinaryBooleanRep::Empty
                                );
                                let valid_false = matches!(false_rep, BinaryBooleanRep::Value(0));
                                if !valid_true || !valid_false {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "boolean element '{}' uses custom binaryBooleanTrueRep/FalseRep (requires interpreter)",
                                        elem_name
                                    )));
                                }
                                // Reject variable-length binary booleans.
                                if *dynamic_length {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "boolean element '{}' uses non-fixed length (requires interpreter)",
                                        elem_name
                                    )));
                                }
                                // Reject non-MSBF bitOrder.
                                if *bit_order != BitOrder::MostSignificantBitFirst {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "element '{}' uses non-MSBF bitOrder (requires interpreter)",
                                        elem_name
                                    )));
                                }
                                // Require static byteOrder for multi-byte boolean loads.
                                let RuntimeValue::Static(bo) = *byte_order else {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "element '{}' uses dynamic byteOrder expression (requires interpreter)",
                                        elem_name
                                    )));
                                };
                                // Default binary boolean width in DFDL §13.10 is 32 bits when implicit.
                                let b_len = explicit_bits.unwrap_or(32);
                                // GFD.240 §13.10 caps binary boolean width at 1..=32 bits (`AUD-14`).
                                if b_len == 0 || b_len > 32 {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "boolean element '{}' bit length {} out of range (requires interpreter)",
                                        elem_name, b_len
                                    )));
                                }
                                (b_len, bo)
                            }
                            PhysicalCodecPlan::BinaryHex {
                                explicit_bits,
                                dynamic_length,
                                byte_order,
                            } => {
                                // Fixed-length hexBinary requires explicit bit length and static byte order;
                                // runtime-length blobs cannot be placed in a static-offset record buffer.
                                if *dynamic_length {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "element '{}' of type hexBinary missing fixed explicit length",
                                        elem_name
                                    )));
                                }
                                let RuntimeValue::Static(bo) = *byte_order else {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "element '{}' uses dynamic byteOrder (requires interpreter)",
                                        elem_name
                                    )));
                                };
                                // Reject hexBinary without a statically known explicit bit width.
                                let b_len = explicit_bits.ok_or_else(|| {
                                    JitError::UnsupportedSchema(format!(
                                        "element '{}' of type hexBinary missing explicit length",
                                        elem_name
                                    ))
                                })?;
                                (b_len, bo)
                            }
                            PhysicalCodecPlan::TextString {
                                encoding,
                                fixed_bit_length,
                                is_plain_raw_text,
                                ..
                            } => {
                                // Only byte-transparent ISO-8859-1 raw fixed-length strings bypass
                                // decoding / U+FFFD replacement safely in JIT under both
                                // `encodingErrorPolicy="error"` and `"replace"` (`AUD-H04`).
                                if !*is_plain_raw_text
                                    || !matches!(
                                        encoding,
                                        RuntimeValue::Static(
                                            dfdl_core::encoding::EncodingKind::Iso8859_1
                                        )
                                    )
                                {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "string element '{}' text formatting/encoding requires interpreter",
                                        elem_name
                                    )));
                                }
                                // Require a statically known bit width for fixed byte-copy into dst buffer.
                                let b_len = fixed_bit_length.ok_or_else(|| {
                                    JitError::UnsupportedSchema(format!(
                                        "string element '{}' missing explicit length (requires interpreter)",
                                        elem_name
                                    ))
                                })?;
                                (b_len, framing.byte_order)
                            }
                            // Arbitrary-precision decimals/bigints, BCD, packed decimal, binary/text
                            // calendars, formatted text numbers/booleans, and repType transforms require
                            // the full interpreter runtime.
                            PhysicalCodecPlan::BinaryDecimalOrBigInt { .. }
                            | PhysicalCodecPlan::BinaryPacked { .. }
                            | PhysicalCodecPlan::BinaryBcd { .. }
                            | PhysicalCodecPlan::BinaryCalendar { .. }
                            | PhysicalCodecPlan::BinaryString { .. }
                            | PhysicalCodecPlan::TextNumber { .. }
                            | PhysicalCodecPlan::TextBoolean { .. }
                            | PhysicalCodecPlan::TextCalendar { .. }
                            | PhysicalCodecPlan::TextHexBinary { .. }
                            | PhysicalCodecPlan::RepType { .. } => {
                                return Err(JitError::UnsupportedSchema(format!(
                                    "simple type '{:?}' on element '{}' not supported for fixed binary JIT layout",
                                    st, elem_name
                                )));
                            }
                        };

                        // Derive destination storage width, signedness, and floating-point flags.
                        let (dst_size, is_signed, is_float) =
                            Self::get_dst_storage_info(*st, bit_len);
                        // Determine whether both wire start offset and bit length fall on byte boundaries;
                        // if either is unaligned, sub-byte bitfield extraction rules apply.
                        let is_byte_aligned =
                            wire_bit_cursor.is_multiple_of(8) && bit_len.is_multiple_of(8);
                        if !is_byte_aligned {
                            // Strings, hexBinary, and IEEE floats cannot be unaligned or sub-byte in JIT,
                            // because Cranelift relies on byte-aligned memcpy/f32/f64 load instructions.
                            if matches!(
                                *st,
                                DfdlSimpleType::String
                                    | DfdlSimpleType::HexBinary
                                    | DfdlSimpleType::Float
                                    | DfdlSimpleType::Double
                            ) {
                                return Err(JitError::UnsupportedSchema(format!(
                                    "non-byte-aligned {:?} element '{}' requires interpreter",
                                    st, elem_name
                                )));
                            }
                            // Sub-byte extraction loads a single 64-bit window from the starting byte;
                            // compute the intra-byte bit offset `[0..7]` and verify the bitfield does
                            // not cross beyond the 8th byte (`bit_in_byte + bit_len <= 64`).
                            let bit_in_byte = *wire_bit_cursor % 8;
                            if bit_in_byte.saturating_add(bit_len) > 64 {
                                return Err(JitError::UnsupportedSchema(format!(
                                    "sub-byte element '{}' spans {} bits (>64, requires interpreter)",
                                    elem_name,
                                    bit_in_byte.saturating_add(bit_len)
                                )));
                            }
                            // Little-endian sub-byte bitfields follow reversed bit numbering not modeled here.
                            if wire_byte_order != ByteOrder::BigEndian {
                                return Err(JitError::UnsupportedSchema(format!(
                                    "little-endian sub-byte element '{}' requires interpreter",
                                    elem_name
                                )));
                            }
                        }
                        // Byte-aligned binary booleans require native Cranelift integer load widths
                        // (1, 2, 4, or 8 bytes); odd byte widths like 24-bit booleans fall back.
                        if *st == DfdlSimpleType::Boolean
                            && is_byte_aligned
                            && !matches!(bit_len, 8 | 16 | 32 | 64)
                        {
                            return Err(JitError::UnsupportedSchema(format!(
                                "byte-aligned boolean element '{}' bit length {} requires interpreter",
                                elem_name, bit_len
                            )));
                        }
                        if st.is_numeric() {
                            // Enforce exact float widths (32/64) and valid integer widths:
                            // sub-byte integers may have any width `1..=dst_size*8`, whereas
                            // byte-aligned integers must fill their full natural width `dst_size*8`.
                            let width_ok = match st {
                                DfdlSimpleType::Float => bit_len == 32,
                                DfdlSimpleType::Double => bit_len == 64,
                                _ => {
                                    bit_len > 0
                                        && bit_len <= dst_size.saturating_mul(8)
                                        && (!is_byte_aligned
                                            || bit_len == dst_size.saturating_mul(8))
                                }
                            };
                            if !width_ok {
                                return Err(JitError::UnsupportedSchema(format!(
                                    "numeric element '{}' width {} bits requires interpreter",
                                    elem_name, bit_len
                                )));
                            }
                        }

                        // Align destination cursor to natural scalar alignment (1, 2, 4, 8; byte arrays use 1)
                        // using power-of-two mask rounding: `(cursor + align - 1) & !(align - 1)`.
                        let align = if matches!(dst_size, 1 | 2 | 4 | 8) {
                            dst_size
                        } else {
                            1
                        };
                        let align_mask = align.saturating_sub(1);
                        *dst_byte_cursor = dst_byte_cursor.saturating_add(align_mask) & !align_mask;

                        if count == 1 {
                            // Emit a single scalar field descriptor and advance both wire and destination cursors.
                            fields.push(JitFieldMeta {
                                name: full_name,
                                simple_type: *st,
                                wire_bit_offset: *wire_bit_cursor,
                                wire_bit_length: bit_len,
                                byte_order: wire_byte_order,
                                dst_offset: *dst_byte_cursor,
                                dst_size,
                                is_signed,
                                is_float,
                            });

                            // Advance cursors contiguously by exact bit width and destination slot bytes.
                            *wire_bit_cursor = wire_bit_cursor.saturating_add(bit_len);
                            *dst_byte_cursor = dst_byte_cursor.saturating_add(dst_size);
                        } else {
                            // Fixed scalar array: reject automatic alignment that would add inter-element padding,
                            // because loop codegen assumes a constant `bit_len` stride between elements.
                            if framing.alignment_bits > 1
                                && framing.alignment_kind == AlignmentKind::Automatic
                                && !bit_len.is_multiple_of(framing.alignment_bits)
                            {
                                return Err(JitError::UnsupportedSchema(format!(
                                    "array '{}' alignment {} incompatible with element bit width {} (requires interpreter)",
                                    elem_name, framing.alignment_bits, bit_len
                                )));
                            }
                            // Snapshot base wire bit and destination byte offsets for element 0.
                            let elem0_bit = *wire_bit_cursor;
                            let dst_base = *dst_byte_cursor;
                            let arr_meta = JitArrayMeta {
                                name: full_name.clone(),
                                simple_type: *st,
                                count,
                                wire_bit_offset: elem0_bit,
                                wire_bit_stride: bit_len,
                                byte_order: wire_byte_order,
                                dst_base_offset: dst_base,
                                dst_elem_stride: dst_size,
                                is_signed,
                                is_float,
                            };
                            // Unroll into indexed JitFieldMeta items whenever counted loop codegen is ineligible
                            // (e.g., count < 4, sub-byte bit stride, or String/HexBinary byte slices).
                            if !arr_meta.is_loop_eligible() {
                                if fields.len().saturating_add(count) > MAX_JIT_UNROLLED_FIELDS {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "unrolling array '{}' ({} elements) exceeds {} field limit (requires interpreter)",
                                        full_name, count, MAX_JIT_UNROLLED_FIELDS
                                    )));
                                }
                                for i in 0..count {
                                    // Element `i` sits at `elem0_bit + i * bit_len` and `dst_base + i * dst_size`.
                                    fields.push(JitFieldMeta {
                                        name: format!("{full_name}[{i}]"),
                                        simple_type: *st,
                                        wire_bit_offset: elem0_bit
                                            .saturating_add(i.saturating_mul(bit_len)),
                                        wire_bit_length: bit_len,
                                        byte_order: wire_byte_order,
                                        dst_offset: dst_base
                                            .saturating_add(i.saturating_mul(dst_size)),
                                        dst_size,
                                        is_signed,
                                        is_float,
                                    });
                                }
                            }
                            // Always record the array metadata descriptor and advance cursors by `count * stride`.
                            arrays.push(arr_meta);
                            *wire_bit_cursor =
                                elem0_bit.saturating_add(bit_len.saturating_mul(count));
                            *dst_byte_cursor =
                                dst_base.saturating_add(dst_size.saturating_mul(count));
                        }
                        Ok(())
                    }
                    // Single-occurrence complex element: descend into its child group without prefixing.
                    SemanticTermKind::ComplexElement { child_id, .. } => Self::flatten_term(
                        schema,
                        *child_id,
                        FlattenState {
                            fields,
                            arrays,
                            branches,
                            wire_bit_cursor,
                            dst_byte_cursor,
                            record_fill_byte,
                        },
                        false,
                        name_prefix,
                    ),
                    // Non-element terms cannot appear inside the element-only branch above.
                    SemanticTermKind::Sequence(_)
                    | SemanticTermKind::Choice(_)
                    | SemanticTermKind::GroupRef(_) => Err(JitError::UnsupportedSchema(format!(
                        "unexpected non-element term '{elem_name}'"
                    ))),
                }
            }
            SemanticTermKind::Choice(choice_plan) => {
                // Align wire cursor before reading the 1-byte branch discriminator tag;
                // the resulting bit offset becomes the shared `tag_bit_offset` for all branches.
                Self::apply_framing_alignment(
                    wire_bit_cursor,
                    framing,
                    "choice",
                    record_fill_byte,
                )?;
                // Choice records cannot have preceding sibling fields or nested choice branches,
                // because Cranelift codegen expects a single top-level branch dispatch table.
                if !fields.is_empty() || !branches.is_empty() {
                    return Err(JitError::UnsupportedSchema(
                        "choice with sibling fields requires interpreter".to_string(),
                    ));
                }
                // Disallow dfdl:choiceDispatchKey (XPath expression dispatch) and explicit
                // dfdl:choiceLength (fixed outer framing padding) which require interpreter logic.
                if !choice_plan.is_jit_dispatch_compatible() || framing.explicit_bits().is_some() {
                    return Err(JitError::UnsupportedSchema(
                        "choice with choiceDispatchKey or explicit choiceLength requires interpreter"
                            .to_string(),
                    ));
                }
                // Preserve 0-based schema branch indices as discriminants even if an unsupported
                // branch is skipped, ensuring runtime discriminant values match schema order.
                let mut discriminant_counter = 0u32;
                let mut seen_tags: Vec<u64> = Vec::new();
                for branch_plan in &choice_plan.branches {
                    // Decline the entire choice if any branch is ineligible so valid branches
                    // are never silently dropped and misreported as `UnknownBranch` (`JIT-6`).
                    let cap_br = schema.check_choice_branch_capability(
                        branch_plan.branch_id,
                        dfdl_sir::semantic::BackendProfile::NativeJitDecoder,
                    );
                    if !cap_br.is_supported() {
                        let reason = cap_br.first_reason().map_or_else(
                            || "choice branch is not JIT-eligible".to_string(),
                            |d| format!("{d}"),
                        );
                        return Err(JitError::UnsupportedSchema(reason));
                    }
                    // Key ranges require range comparisons not supported in single-byte tag dispatch.
                    if branch_plan.has_key_ranges {
                        return Err(JitError::UnsupportedSchema(
                            "choiceBranchKeyRanges requires interpreter".to_string(),
                        ));
                    }
                    // Require a unique 1-byte tag (from choiceBranchKey or 1-byte static initiator).
                    let tag_val = u64::from(branch_plan.single_byte_tag.ok_or_else(|| {
                        JitError::UnsupportedSchema(
                            "choice branch missing single-byte choiceBranchKey or 1-byte initiator (requires interpreter)"
                                .to_string(),
                        )
                    })?);
                    // Reject duplicate tag bytes across branches so dispatch remains deterministic.
                    if seen_tags.contains(&tag_val) {
                        return Err(JitError::UnsupportedSchema(format!(
                            "duplicate choice branch tag {tag_val} requires interpreter"
                        )));
                    }
                    seen_tags.push(tag_val);

                    // Flatten each branch from the shared choice entry wire and destination cursors.
                    // `is_choice_branch_root = true` authorizes a 1-byte static initiator on the root term.
                    let mut branch_fields = Vec::new();
                    let mut branch_arrays = Vec::new();
                    let mut dummy_branches = Vec::new();
                    let mut branch_wire_cursor = *wire_bit_cursor;
                    let mut branch_dst_cursor = *dst_byte_cursor;

                    // Reject branch roots whose framing shifts or case-folds the 1-byte initiator (`AUD-C05`),
                    // and capture any static 1-byte initiator on the branch root for `writes_tag_byte` (`AUD-H05`).
                    let mut branch_static_initiator_id = None;
                    if let Some(br_term) = schema.semantic_term(branch_plan.branch_id) {
                        let bf = &br_term.framing;
                        if let dfdl_sir::semantic::DelimiterKind::Static(sd_id) = bf.initiator {
                            branch_static_initiator_id = Some(sd_id);
                        }
                        if matches!(
                            choice_plan.parse_dispatch,
                            dfdl_sir::semantic::ChoiceParseDispatch::Sequential { .. }
                        ) && (bf.leading_skip_bits > 0
                            || bf.alignment_bits > 8
                            || bf.ignore_case
                            || !matches!(
                                bf.initiator,
                                dfdl_sir::semantic::DelimiterKind::Static(_)
                            ))
                        {
                            return Err(JitError::UnsupportedSchema(
                                "sequential choice branch with skip/alignment/ignoreCase requires interpreter"
                                    .to_string(),
                            ));
                        }
                    }
                    // Lower the branch subtree; abort JIT compilation if any branch fails (`JIT-6`).
                    Self::flatten_term(
                        schema,
                        branch_plan.branch_id,
                        FlattenState {
                            fields: &mut branch_fields,
                            arrays: &mut branch_arrays,
                            branches: &mut dummy_branches,
                            wire_bit_cursor: &mut branch_wire_cursor,
                            dst_byte_cursor: &mut branch_dst_cursor,
                            record_fill_byte,
                        },
                        true,
                        "",
                    )?;
                    // Nested choices inside branches are deferred to the interpreter.
                    if !dummy_branches.is_empty() {
                        return Err(JitError::UnsupportedSchema(
                            "nested choice requires interpreter".to_string(),
                        ));
                    }

                    // Ensure the branch consumes at least the 1-byte (8-bit) discriminator tag,
                    // guaranteeing `min_wire_bytes` covers the tag byte read during dispatch.
                    if branch_wire_cursor < (*wire_bit_cursor).saturating_add(8) {
                        return Err(JitError::UnsupportedSchema(
                            "choice branch shorter than 1-byte discriminator tag requires interpreter"
                                .to_string(),
                        ));
                    }

                    // Round total branch wire bits up to bytes and emit the branch layout.
                    let min_bytes = branch_wire_cursor.saturating_add(7) / 8;
                    let writes_tag_byte = if matches!(
                        choice_plan.parse_dispatch,
                        dfdl_sir::semantic::ChoiceParseDispatch::Sequential { .. }
                    ) {
                        true
                    } else if let Some(sd_id) = branch_static_initiator_id {
                        // Direct-dispatch branch with a 1-byte static initiator must emit that
                        // initiator byte at `tag_bit_offset`; reject mismatched key vs. initiator.
                        let init_byte = schema.static_delim(sd_id).and_then(|sd| {
                            (sd.raw.len() == 1)
                                .then(|| sd.raw.as_bytes().first().copied())
                                .flatten()
                        });
                        if init_byte.map(u64::from) != Some(tag_val) {
                            return Err(JitError::UnsupportedSchema(
                                "choice branch initiator byte does not match choiceBranchKey"
                                    .to_string(),
                            ));
                        }
                        true
                    } else {
                        false
                    };
                    branches.push(JitBranchLayout {
                        discriminant: discriminant_counter,
                        tag_value: tag_val,
                        tag_bit_offset: *wire_bit_cursor,
                        tag_bit_length: 8,
                        fields: branch_fields,
                        arrays: branch_arrays,
                        min_wire_bytes: min_bytes,
                        writes_tag_byte,
                    });

                    // Advance schema branch index for the next branch in choice_plan.branches.
                    discriminant_counter = discriminant_counter.saturating_add(1);
                }
                // Fail over to the interpreter if the choice has no branches.
                if branches.is_empty() {
                    return Err(JitError::UnsupportedSchema(
                        "choice has no JIT-compatible branches".to_string(),
                    ));
                }
                Ok(())
            }
            SemanticTermKind::GroupRef(gref) => {
                // Transparent group references (no own framing/alignment) forward directly to
                // `ultimate_target` while preserving `is_choice_branch_root` and `name_prefix`.
                if gref.is_transparent {
                    return Self::flatten_term(
                        schema,
                        gref.ultimate_target,
                        FlattenState {
                            fields,
                            arrays,
                            branches,
                            wire_bit_cursor,
                            dst_byte_cursor,
                            record_fill_byte,
                        },
                        is_choice_branch_root,
                        name_prefix,
                    );
                }
                // Non-transparent group references apply their own framing alignment before
                // descending into `immediate_target`.
                Self::apply_framing_alignment(
                    wire_bit_cursor,
                    framing,
                    "groupRef",
                    record_fill_byte,
                )?;
                Self::flatten_term(
                    schema,
                    gref.immediate_target,
                    FlattenState {
                        fields,
                        arrays,
                        branches,
                        wire_bit_cursor,
                        dst_byte_cursor,
                        record_fill_byte,
                    },
                    is_choice_branch_root,
                    name_prefix,
                )
            }
        }
    }

    /// Maps a [`DfdlSimpleType`] and wire bit width to `(dst_size, is_signed, is_float)`.
    ///
    /// Determines the destination record buffer representation for each simple type:
    /// - `Boolean` always uses 1 byte (`0x00` or `0x01`) regardless of wire width.
    /// - Fixed-width integers use their natural C-ABI power-of-two byte widths (`1`, `2`, `4`, `8`).
    /// - `Float` (`4` bytes) and `Double` (`8` bytes) set both `is_signed = true` and `is_float = true`.
    /// - `String`, `HexBinary`, and temporal/fallback types allocate `ceil(bit_len / 8)` raw bytes.
    ///
    /// # Arguments
    /// - `st`: DFDL simple type of the element.
    /// - `bit_len`: Wire bit width used to compute `ceil(bit_len / 8)` for byte-slice types.
    ///
    /// # Returns
    /// A tuple `(dst_size, is_signed, is_float)`:
    /// - `dst_size`: Destination slot width in bytes (`1`, `2`, `4`, `8` for fixed scalars,
    ///   `1` for `Boolean`, and `ceil(bit_len / 8)` for `String`, `HexBinary`, and temporal/fallback types).
    /// - `is_signed`: `true` for signed integers (`Byte`, `Short`, `Int`, `Long`) and floats (`Float`, `Double`).
    /// - `is_float`: `true` only for `Float` and `Double`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (Simple Types)
    fn get_dst_storage_info(st: DfdlSimpleType, bit_len: usize) -> (usize, bool, bool) {
        // Round bit length up to whole bytes for non-fixed-width destination slots.
        let byte_len = bit_len.saturating_add(7) / 8;
        match st {
            // Booleans normalize to 1 byte (false=0, true=1) in the destination buffer.
            DfdlSimpleType::Boolean => (1, false, false),
            // 8-bit signed/unsigned integers.
            DfdlSimpleType::Byte => (1, true, false),
            DfdlSimpleType::UnsignedByte => (1, false, false),
            // 16-bit signed/unsigned integers.
            DfdlSimpleType::Short => (2, true, false),
            DfdlSimpleType::UnsignedShort => (2, false, false),
            // 32-bit signed/unsigned integers and IEEE-754 f32.
            DfdlSimpleType::Int => (4, true, false),
            DfdlSimpleType::UnsignedInt => (4, false, false),
            DfdlSimpleType::Float => (4, true, true),
            // 64-bit signed/unsigned integers and IEEE-754 f64.
            DfdlSimpleType::Long => (8, true, false),
            DfdlSimpleType::UnsignedLong => (8, false, false),
            DfdlSimpleType::Double => (8, true, true),
            // Variable-width fixed-size raw byte buffers (1-byte aligned).
            DfdlSimpleType::String
            | DfdlSimpleType::HexBinary
            | DfdlSimpleType::Time
            | DfdlSimpleType::Date
            | DfdlSimpleType::DateTime => (byte_len, false, false),
            // Fallback for any remaining simple types (rejected later by codec/validate checks).
            _ => (byte_len, false, false),
        }
    }
}
