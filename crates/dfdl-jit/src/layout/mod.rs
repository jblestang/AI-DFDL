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
use dfdl_core::io::traits::ByteOrder;
use dfdl_sir::semantic::{SemanticSchema, SemanticTermKind};
use dfdl_sir::types::NodeId;

use crate::error::{JitError, JitResult};

/// Term-flattening pass lowering semantic schema trees into flat JIT wire/dst layouts.
mod flatten;
/// Bounds, alignment, and `Offset32` safety proof validation for compiled [`JitRecordLayout`]s.
mod validate;

use flatten::FlattenState;

/// Hard upper bound on compiled JIT destination record and wire buffer sizes (16 MiB).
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

}
