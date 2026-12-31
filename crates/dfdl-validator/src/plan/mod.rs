//! Validator execution plan compiler (`ValidatorPlan`) lowered from Semantic IR.
//!
//! # Module Purpose
//!
//! Compiles a validated `SemanticSchema` subtree into a flat, self-contained sequence
//! of `ValidatorOp` instructions executed by the portable fixed-binary validator kernel.
//! Unlike the general interpreter, this planner pre-computes exact bit offsets, wire
//! decoders, XSD facet constants, and integer-keyed choice dispatch tables ahead of time
//! so runtime validation performs no schema graph traversal, no heap allocation for
//! unreferenced fields, and no dynamic property evaluation.
//!
//! # Architecture Role
//!
//! 1. **Capability gating**: `ValidatorPlan::compile_subtree` first invokes
//!    `SemanticSchema::check_subtree_capability` with
//!    `BackendProfile::PortableBinaryValidator` to reject schemas containing dynamic
//!    expressions (other than `choiceDispatchKey`), assertions, variables, hidden groups,
//!    or variable-length framing.
//! 2. **Slot liveness analysis**: `collect_live_dispatch_slots` scans `expr_inventory`
//!    for parsed `ChoiceDispatchKey` path dependencies and assigns dense 0-based
//!    `ValueSlotId` indices strictly to scalar fields referenced by downstream choices.
//! 3. **Static layout lowering**: `lower_term` walks the semantic term tree with a
//!    running 0-based `cursor` (in bits), enforcing `leadingSkip` and alignment rules,
//!    collapsing unreferenced, unconstrained fixed binary integer/hex fields into
//!    `ValidatorOp::SkipCheckedBits`, and lowering fixed-count scalar arrays into
//!    `ValidatorOp::FixedArrayLoop`.
//! 4. **Bounds synthesis**: `compute_wire_bounds` computes the minimum required wire
//!    bits (`min_wire_bits`) and optional exact bit length (`exact_wire_bits`) across
//!    all execution paths.
//!
//! # Key Invariants
//!
//! - Every `bit_offset`, `bit_length`, `elem_bit_stride`, and `end_bit_offset` is
//!   expressed in **bits** (0-based from the start of the active subtree buffer).
//! - Cursor arithmetic uses saturating addition (`saturating_add`) and subtraction
//!   (`saturating_sub`) to prevent silent `usize` wraparound on pathological schemas.
//! - Skipping an unconstrained scalar or array (`ValidatorOp::SkipCheckedBits`) still
//!   checks exact wire bounds at runtime; no out-of-bounds read can be elided.
//! - Choice branches start from the same post-alignment `cursor`; after lowering all
//!   branches, the parent cursor advances to the minimum branch exit offset so
//!   subsequent sibling offsets remain conservative, while `exact_wire_bits` is `None`
//!   whenever branch lengths differ.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Simple types and facets)
//! - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Element validation semantics)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment, leadingSkip, byteOrder, bitOrder)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary numbers)
//! - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choices and dispatch keys)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`xs:element/@fixed`)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Simple type constraining facets)

/// Schema-to-`ValidatorOp` lowering pass for static fixed-binary validation plans.
mod lower;
/// Scalar wire-codec and XSD facet compilation helpers (`build_scalar_op`).
mod scalar;

pub(crate) use lower::{
    apply_alignment, collect_live_dispatch_slots, compute_wire_bounds, lower_term,
    single_reason_report, LowerCtx,
};
pub(crate) use scalar::build_scalar_op;

extern crate alloc;
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;

use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::kernel::state::ValueSlotId;
use dfdl_core::pattern::DfdlRegex;
use dfdl_sir::semantic::{
    BackendProfile, BcdNumericLayout, CapabilityReport, CapabilityStatus, SemanticSchema,
    SemanticTermKind, UnsupportedReason,
};
use dfdl_sir::types::{BinaryBooleanRep, LengthKind, NodeId, TextJustification};

use crate::expr::SlotExpr;

/// Wire decoding strategy for a validated scalar field.
///
/// Maps a `PhysicalCodecPlan` (or the physical representation under a `dfdlx:repType`
/// alias) onto the closed set of fixed-width wire encodings supported by the portable
/// binary validator kernel.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Strings)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Binary integers)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary booleans)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Opaque `xs:hexBinary`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireKind {
    /// Two's-complement (`signed: true`) or unsigned binary integer (`1..=64` bits).
    ///
    /// Signed values are sign-extended from `bit_length` bits into `i128` at runtime
    /// before comparison against `ScalarConst::Int`, `ScalarRange`, or `rep_values`.
    Int {
        /// Whether the physical wire value uses two's-complement sign extension.
        signed: bool,
    },
    /// IEEE 754 single-precision 32-bit binary floating-point number (`xs:float`).
    Float32,
    /// IEEE 754 double-precision 64-bit binary floating-point number (`xs:double`).
    Float64,
    /// Fixed-width binary boolean (`xs:boolean`) decoded via configured integer bit patterns.
    ///
    /// Both `true_rep` and `false_rep` encode `BinaryBooleanRep` rules (`Value(i64)`,
    /// `Empty` meaning any non-matching value, or `NotSpecified`).
    Bool {
        /// Representation value(s) interpreted as logical `true`.
        true_rep: BinaryBooleanRep,
        /// Representation value(s) interpreted as logical `false`.
        false_rep: BinaryBooleanRep,
    },
    /// Byte-aligned fixed-length opaque `xs:hexBinary` payload.
    ///
    /// `bit_length` is always a multiple of 8 bits.
    HexBinary,
    /// Byte-aligned fixed-length `US-ASCII` string (`xs:string`).
    ///
    /// Runtime validation verifies that every byte in the fixed span is a valid 7-bit
    /// ASCII code point (`<= 0x7F`) in addition to any `fixed` or `enumeration` checks.
    AsciiString,
}

/// Precompiled scalar constant used for `fixed`, `enumeration`, and `repValues` checks.
///
/// Values are normalized at plan-compile time to match the `WireKind` of their owning
/// `ScalarCheckOp` so runtime validation can perform direct slice or numeric equality
/// without lexical parsing.
#[derive(Debug, Clone, PartialEq)]
pub enum ScalarConst {
    /// Signed or unsigned integer constant widened to `i128` to cover full 64-bit signed
    /// and unsigned ranges uniformly.
    Int(i128),
    /// IEEE 754 floating-point constant widened to `f64`.
    Float(f64),
    /// Logical boolean constant (`true` or `false`).
    Bool(bool),
    /// Exact raw byte sequence for `xs:hexBinary` `fixed` or `enumeration` matching.
    Bytes(Vec<u8>),
    /// Exact `US-ASCII` byte sequence for `xs:string` `fixed` or `enumeration` matching.
    Text(Vec<u8>),
}

/// Precompiled inclusive/exclusive numeric bounds extracted from XSD restriction facets.
///
/// Stores integer (`i128`) and floating-point (`f64`) bounds in separate optional fields
/// according to the owning element's `WireKind` (`WireKind::Int` vs
/// `WireKind::Float32`/`WireKind::Float64`). Multiple bounds may be active simultaneously
/// (e.g., both `minInclusive` and `maxExclusive`).
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`minInclusive`,
///   `maxInclusive`, `minExclusive`, `maxExclusive` facets)
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ScalarRange {
    /// Integer inclusive lower bound (`xs:minInclusive`, requires `value >= bound`).
    pub min_i128_inc: Option<i128>,
    /// Integer inclusive upper bound (`xs:maxInclusive`, requires `value <= bound`).
    pub max_i128_inc: Option<i128>,
    /// Integer exclusive lower bound (`xs:minExclusive`, requires `value > bound`).
    pub min_i128_exc: Option<i128>,
    /// Integer exclusive upper bound (`xs:maxExclusive`, requires `value < bound`).
    pub max_i128_exc: Option<i128>,
    /// Float inclusive lower bound (`xs:minInclusive`, requires `value >= bound`).
    pub min_f64_inc: Option<f64>,
    /// Float inclusive upper bound (`xs:maxInclusive`, requires `value <= bound`).
    pub max_f64_inc: Option<f64>,
    /// Float exclusive lower bound (`xs:minExclusive`, requires `value > bound`).
    pub min_f64_exc: Option<f64>,
    /// Float exclusive upper bound (`xs:maxExclusive`, requires `value < bound`).
    pub max_f64_exc: Option<f64>,
}

impl ScalarRange {
    /// Returns `true` when at least one numeric bound is active.
    ///
    /// Used by `compile_scalar_range` to collapse an all-`None` `ScalarRange` into
    /// `None` so `ScalarCheckOp` avoids unnecessary range checks and skip-eligibility
    /// remains trivial to test.
    ///
    /// # Returns
    ///
    /// `true` if any of the eight `Option` bound fields is `Some(_)`; `false` otherwise.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.min_i128_inc.is_some()
            || self.max_i128_inc.is_some()
            || self.min_i128_exc.is_some()
            || self.max_i128_exc.is_some()
            || self.min_f64_inc.is_some()
            || self.max_f64_inc.is_some()
            || self.min_f64_exc.is_some()
            || self.max_f64_exc.is_some()
    }
}

/// Optional ASCII trimming and XSD string-facet metadata for `ValidatorPlan v2` (`IPS`).
///
/// Boxed on [`ScalarCheckOp::text_constraints`] so static fixed-binary plans pay only a null
/// pointer check while protocol-inspector plans enforce exact `textTrimKind="padChar"`,
/// `minLength`/`maxLength`/`length`, and precompiled `xs:pattern` checks.
#[derive(Debug, Clone)]
pub struct AsciiFacetSpec {
    /// Single-byte ASCII pad character to trim before XSD comparison (`dfdl:textTrimKind="padChar"`).
    pub trim_pad_byte: Option<u8>,
    /// Justification controlling left/right/center trimming (`dfdl:textStringJustification`).
    pub justification: TextJustification,
    /// Optional `xs:minLength` constraint (in ASCII bytes / chars).
    pub min_length: Option<usize>,
    /// Optional `xs:maxLength` constraint (in ASCII bytes / chars).
    pub max_length: Option<usize>,
    /// Optional exact `xs:length` constraint (in ASCII bytes / chars).
    pub exact_length: Option<usize>,
    /// Precompiled XSD `xs:pattern` regular expressions (logical `AND` across all entries).
    pub patterns: Vec<Arc<DfdlRegex>>,
}

impl PartialEq for AsciiFacetSpec {
    fn eq(&self, other: &Self) -> bool {
        self.trim_pad_byte == other.trim_pad_byte
            && self.justification == other.justification
            && self.min_length == other.min_length
            && self.max_length == other.max_length
            && self.exact_length == other.exact_length
            && self.patterns.len() == other.patterns.len()
    }
}

/// Self-contained scalar extraction and constraint check plan.
///
/// Captures every physical framing parameter (`bit_offset`, `bit_length`, `byte_order`,
/// `bit_order`), wire decoder (`wire_kind`), slot retention (`retain_slot`), and
/// precompiled validation constraint (`fixed`, `enumeration`, `range`, `rep_values`)
/// needed to validate one scalar element without consulting `SemanticSchema` at runtime.
#[derive(Debug, Clone, PartialEq)]
pub struct ScalarCheckOp {
    /// Owning schema element `NodeId` (used for diagnostics and error reporting).
    pub term_id: NodeId,
    /// Exact 0-based start bit offset in the active layout, or `0` when used as an
    /// occurrence-relative `elem_op` template inside `ValidatorOp::FixedArrayLoop`.
    pub bit_offset: usize,
    /// Fixed wire width in bits (`>= 1` for integers/booleans, `32`/`64` for floats,
    /// multiple of 8 for `HexBinary` and `AsciiString`).
    pub bit_length: usize,
    /// Static wire byte order (`BigEndian` or `LittleEndian`).
    pub byte_order: ByteOrder,
    /// Static wire bit order (`MostSignificantBitFirst` or `LeastSignificantBitFirst`).
    pub bit_order: BitOrder,
    /// Physical wire representation decoder kind.
    pub wire_kind: WireKind,
    /// Optional runtime slot index where the decoded integer value must be stored for a
    /// downstream `dfdl:choiceDispatchKey` expression.
    pub retain_slot: Option<ValueSlotId>,
    /// Precompiled `xs:element/@fixed` constraint, if present.
    pub fixed: Option<ScalarConst>,
    /// Precompiled `xs:enumeration` allowed values (omitted for `RepType` elements where
    /// physical validity is governed by `rep_values`).
    pub enumeration: Option<Vec<ScalarConst>>,
    /// Precompiled numeric range facet constraints (`minInclusive`/`maxInclusive`/etc.).
    pub range: Option<ScalarRange>,
    /// Normative `dfdlx:repValues` allowed integer wire codes (`InvalidRepValue`
    /// processing error when a decoded `RepType` code is absent from this list).
    pub rep_values: Option<Vec<i128>>,
    /// When `true` on `WireKind::AsciiString`, bytes `> 0x7F` raise `NonAsciiChar`
    /// (`dfdl:encodingErrorPolicy="error"`). When `false`, replacement policy allows them.
    pub error_on_non_ascii: bool,
    /// Optional boxed ASCII trimming, length, and regex facet metadata (`ValidatorPlan v2`).
    pub text_constraints: Option<Box<AsciiFacetSpec>>,
    /// When `true`, any error-severity XSD facet mismatch on this scalar escalates to
    /// `ProcessingFailureKind::AssertionFailed` (implements `dfdl:assert { dfdl:checkConstraints(.) }`).
    pub fatal_facets: bool,
}

/// Choice discriminator value source for `ValidatorOp::TaggedChoice`.
///
/// Direct choices dispatch either on a previously decoded scalar retained in a
/// `ValueSlotId` or on a bounded lookahead read directly from the input bitstream.
///
/// # Normative References
///
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`dfdl:choiceDispatchKey`)
/// - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226) (`dfdlx:lookAhead` extension)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChoiceTagSource {
    /// Tag read from a retained prior scalar element's `ValueSlotId`.
    ///
    /// The referenced scalar must appear earlier in parse order and have been compiled
    /// with `retain_slot: Some(slot)`.
    Slot(ValueSlotId),
    /// Bounded unsigned lookahead tag (`dfdlx:lookAhead(offset, bit_count)`).
    ///
    /// Reads `bit_count` bits as an unsigned integer without advancing the wire cursor.
    LookAheadBits {
        /// Absolute 0-based bit offset in the active wire buffer (`choice_cursor + offset_bits`).
        bit_offset: usize,
        /// Bit width of the lookahead unsigned integer (`1..=64`).
        bit_count: u8,
        /// Bit order governing bit extraction within bytes.
        bit_order: BitOrder,
        /// Byte order in scope on the choice term.
        byte_order: ByteOrder,
    },
}

/// One statically planned choice branch in a `ValidatorOp::TaggedChoice`.
///
/// Holds the exact integer dispatch keys and inclusive integer ranges targeting this
/// branch, the lowered sequence of validation operations for the branch body, and the
/// cumulative bit cursor upon exiting the branch.
///
/// # Normative References
///
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`dfdl:choiceBranchKey`)
/// - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197) (`dfdl:choiceBranchKeyRanges`)
#[derive(Debug, Clone, PartialEq)]
pub struct ChoiceBranchOps {
    /// Deduplicated integer dispatch keys (`dfdl:choiceBranchKey` tokens or fallback
    /// `single_byte_tag`) mapped to this branch.
    pub exact_keys: Vec<i128>,
    /// Inclusive integer key ranges (`[min, max]`) from `dfdl:choiceBranchKeyRanges`
    /// mapped to this branch.
    pub key_ranges: Vec<(i128, i128)>,
    /// Sequential `ValidatorOp` instructions validating this branch's body.
    pub ops: Vec<ValidatorOp>,
    /// Total consumed 0-based wire bit cursor at branch exit (used to compute
    /// `min_wire_bits` and `exact_wire_bits` across all candidate branches).
    pub end_bit_offset: usize,
}

/// One branch inside a cursor-relative [`ValidatorOp::CursorTaggedChoice`].
#[derive(Debug, Clone, PartialEq)]
pub struct CursorChoiceBranch {
    /// Deduplicated integer dispatch keys matching this branch.
    pub exact_keys: Vec<i128>,
    /// Inclusive integer key ranges (`[min, max]`) matching this branch.
    pub key_ranges: Vec<(i128, i128)>,
    /// Sequential cursor-relative `ValidatorOp` instructions validating this branch body.
    pub ops: Vec<ValidatorOp>,
}

/// High-speed validation instruction generated by `ValidatorPlan::compile_subtree` or
/// `ValidatorPlan::compile_protocol_inspector_subtree`.
///
/// Static plans use `SkipCheckedBits`, `CheckScalar`, `FixedArrayLoop`, and `TaggedChoice`.
/// Cursor-relative IPS v2 plans add framing, BCD, dynamic length/occurs, predicate, and
/// variable-length choice opcodes while reusing the same scalar decoder core.
#[derive(Debug, Clone, PartialEq)]
pub enum ValidatorOp {
    /// Unreferenced, unconstrained fixed binary integer or `xs:hexBinary` field.
    ///
    /// At runtime, only checks that `bit_offset + bit_length` lies within the available
    /// wire buffer length without decoding or validating field contents.
    SkipCheckedBits {
        /// Owning element `NodeId`.
        term_id: NodeId,
        /// Exact 0-based start bit offset in the active layout.
        bit_offset: usize,
        /// Exact bit span checked against input buffer length (may cover a full
        /// contiguous fixed array when every element is skip-eligible and aligned).
        bit_length: usize,
    },
    /// Decode and validate a single scalar field, optionally storing its integer value
    /// into `ScalarCheckOp::retain_slot`.
    CheckScalar(ScalarCheckOp),
    /// Validate a fixed-count scalar array (`count >= 2`) in a tight loop.
    ///
    /// Occurrence `i` (0-based, `0 <= i < count`) starts at
    /// `start_bit_offset + i * elem_bit_stride` bits.
    FixedArrayLoop {
        /// Owning element `NodeId`.
        term_id: NodeId,
        /// Exact fixed occurrence count (`>= 2`).
        count: usize,
        /// Starting 0-based bit offset of element `0`.
        start_bit_offset: usize,
        /// Fixed stride in bits between consecutive array occurrences, including any
        /// per-element automatic alignment padding.
        elem_bit_stride: usize,
        /// Per-element check template (`bit_offset` is `0`, relative to each
        /// occurrence's starting bit offset).
        elem_op: ScalarCheckOp,
    },
    /// Dispatch across statically analyzed choice branches via retained slot or lookahead.
    TaggedChoice {
        /// Owning choice `NodeId`.
        choice_term_id: NodeId,
        /// Source of integer branch discriminator tag.
        tag_source: ChoiceTagSource,
        /// Candidate branches evaluated in schema declaration order for a matching key.
        branches: Vec<ChoiceBranchOps>,
    },
    /// Cursor-mode alignment check or automatic zero-cost cursor advance (`DFDL §12.1`).
    AlignCursor {
        /// Owning schema term `NodeId`.
        term_id: NodeId,
        /// Required alignment boundary in bits (`>= 2`).
        alignment_bits: usize,
        /// `true` for `alignmentKind="manual"` (violation raises `AlignmentError`).
        manual: bool,
    },
    /// Cursor-mode exact initiator / magic byte-sequence check (`DFDL §12.2`).
    MatchConstBytes {
        /// Owning schema term `NodeId`.
        term_id: NodeId,
        /// Expected byte sequence matched at the byte-aligned cursor.
        expected: Vec<u8>,
    },
    /// Cursor-mode relative checked skip (used for `leadingSkip` and unconstrained fixed fields).
    SkipRelativeBits {
        /// Owning schema term `NodeId`.
        term_id: NodeId,
        /// Relative bit count to verify and skip from the current cursor.
        bit_length: usize,
    },
    /// Cursor-mode scalar decode/check at the current cursor (`sc.bit_offset` is `0`).
    CheckRelativeScalar(ScalarCheckOp),
    /// Cursor-mode strict packed BCD calendar validation delegating to `dfdl-kernel`.
    CheckBcdCalendar {
        /// Owning calendar element `NodeId`.
        term_id: NodeId,
        /// Precompiled nibble-slot BCD calendar layout (`CalendarPlan::bcd_layout`).
        layout: BcdNumericLayout,
    },
    /// Cursor-mode dynamic-length skip (`dfdl:length="{ expr }"` on opaque/ASCII fields).
    DynamicSkip {
        /// Owning element `NodeId`.
        term_id: NodeId,
        /// Precompiled integer expression evaluating the element length in `unit_bits`.
        len_expr: SlotExpr,
        /// Multiplier converting expression length units to bits (`1` for bits, `8` for bytes/ASCII chars).
        unit_bits: usize,
        /// `true` when checking an ASCII `xs:string` payload.
        is_ascii: bool,
        /// When `true` and `is_ascii`, bytes `> 0x7F` fail with `NonAsciiChar`.
        error_on_non_ascii: bool,
    },
    /// Cursor-mode bounded frame (`ComplexElement` with fixed or expression-driven explicit length).
    ExplicitLengthFrame {
        /// Owning complex element `NodeId`.
        term_id: NodeId,
        /// Static frame length in bits when `lengthKind="explicit"` uses a constant.
        fixed_bits: Option<usize>,
        /// Dynamic length expression when `lengthKind="explicit"` uses `{ expr }`.
        len_expr: Option<SlotExpr>,
        /// Multiplier converting `len_expr` units to bits (`1` or `8`).
        unit_bits: usize,
        /// Nested cursor-mode instructions executed inside `[cursor .. cursor + frame_bits]`.
        body: Vec<ValidatorOp>,
    },
    /// Cursor-mode expression-counted array (`dfdl:occursCount="{ expr }"`).
    DynamicArrayLoop {
        /// Owning element `NodeId`.
        term_id: NodeId,
        /// Precompiled integer expression yielding exact occurrence count.
        count_expr: SlotExpr,
        /// Declared XSD `minOccurs` bound.
        min_occurs: usize,
        /// Declared XSD `maxOccurs` bound (`None` if `unbounded`).
        max_occurs: Option<usize>,
        /// Body instructions executed once per occurrence.
        body: Vec<ValidatorOp>,
    },
    /// Cursor-mode parsed or variable-implicit array (`occursCountKind="parsed" | "implicit"`).
    ParsedArrayLoop {
        /// Owning element `NodeId`.
        term_id: NodeId,
        /// Declared XSD `minOccurs` bound.
        min_occurs: usize,
        /// Declared XSD `maxOccurs` bound (`None` if `unbounded`).
        max_occurs: Option<usize>,
        /// When `true`, models `<dfdl:discriminator testKind="pattern" testPattern="."/>`:
        /// if data remains in the active frame, another occurrence is mandatory and errors abort.
        dot_discriminator: bool,
        /// Body instructions executed per occurrence inside a transactional checkpoint.
        body: Vec<ValidatorOp>,
    },
    /// Cursor-mode boolean `dfdl:assert` expression predicate evaluated over retained slots.
    CheckPredicate {
        /// Owning term `NodeId`.
        term_id: NodeId,
        /// Precompiled boolean bytecode predicate.
        expr: SlotExpr,
        /// `true` for `failureType="recoverableError"`, `false` for `processingError`.
        recoverable: bool,
    },
    /// Cursor-mode direct-dispatch choice with variable-length branches.
    CursorTaggedChoice {
        /// Owning choice `NodeId`.
        choice_term_id: NodeId,
        /// Source of integer discriminator tag (offsets in `LookAheadBits` are relative to cursor).
        tag_source: ChoiceTagSource,
        /// Candidate branches evaluated in declaration order.
        branches: Vec<CursorChoiceBranch>,
    },
}

/// Compiled fixed-binary validation plan derived from validated Semantic IR.
///
/// Produced by `ValidatorPlan::compile` or `ValidatorPlan::compile_subtree` and
/// consumed by the portable binary validator runtime. Encapsulates the flat operation
/// stream, static wire length bounds, slot budget, and compile-time skip/check counts.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidatorPlan {
    /// Root complex element `NodeId` from which this plan was compiled.
    pub(crate) root_term_id: NodeId,
    /// Ordered top-level validation operations covering the entire subtree.
    pub(crate) ops: Vec<ValidatorOp>,
    /// Minimum number of wire bits required across all execution paths.
    pub(crate) min_wire_bits: usize,
    /// Exact wire bit length when every execution path consumes the same number of bits,
    /// or `None` when a `TaggedChoice` has branches of differing bit lengths.
    pub(crate) exact_wire_bits: Option<usize>,
    /// Total number of dense `ValueSlotId` slots allocated for `choiceDispatchKey` use.
    pub(crate) slot_count: usize,
    /// Count of scalar or array operations lowered to `ValidatorOp::SkipCheckedBits`.
    pub(crate) skipped_field_count: usize,
    /// Count of scalar or array operations lowered to `CheckScalar` or `FixedArrayLoop`.
    pub(crate) checked_field_count: usize,
    /// `true` for cursor-relative IPS v2 plans compiled via `compile_protocol_inspector*`.
    is_cursor_plan: bool,
}

impl ValidatorPlan {
    /// Compiles a validation plan for the schema's root element.
    ///
    /// Delegates directly to `ValidatorPlan::compile_subtree` using
    /// `schema.root_element_id()`.
    ///
    /// # Arguments
    ///
    /// * `schema` - Lowered `SemanticSchema` whose root element is to be compiled.
    ///
    /// # Returns
    ///
    /// A compiled `ValidatorPlan` ready for streaming or whole-buffer validation.
    ///
    /// # Errors
    ///
    /// Returns `CapabilityReport` if the root subtree uses constructs outside the
    /// `BackendProfile::PortableBinaryValidator` capability subset.
    pub fn compile(schema: &SemanticSchema) -> Result<Self, CapabilityReport> {
        Self::compile_subtree(schema, schema.root_element_id())
    }

    /// Compiles a validation plan for the complex element subtree rooted at `root_id`.
    ///
    /// Performs capability verification, live dispatch-slot allocation, recursive term
    /// lowering, and wire-bound synthesis.
    ///
    /// # Arguments
    ///
    /// * `schema` - Lowered `SemanticSchema` containing all semantic terms and plans.
    /// * `root_id` - `NodeId` of the root `ComplexElement` to compile.
    ///
    /// # Returns
    ///
    /// A compiled `ValidatorPlan` with static bit offsets and precompiled constraints.
    ///
    /// # Errors
    ///
    /// Returns `CapabilityReport` if `root_id` is not a `ComplexElement`, is missing from
    /// `schema`, or contains descendants outside `BackendProfile::PortableBinaryValidator`.
    pub fn compile_subtree(
        schema: &SemanticSchema,
        root_id: NodeId,
    ) -> Result<Self, CapabilityReport> {
        // Gate planning on the static PortableBinaryValidator capability analysis first
        // so unsupported DFDL features (e.g., delimiters, variables, assertions) fail early.
        let report =
            schema.check_subtree_capability(root_id, BackendProfile::PortableBinaryValidator);
        if !report.is_supported() {
            return Err(report);
        }

        // Assign dense ValueSlotIds only to scalar nodes referenced by parsed
        // ChoiceDispatchKey expressions; unreferenced scalars need no slot storage.
        let live_slots = collect_live_dispatch_slots(schema);
        let root_term = schema.semantic_term(root_id).ok_or_else(|| {
            single_reason_report(
                root_id,
                "<missing>",
                UnsupportedReason::MissingTerm(root_id),
            )
        })?;
        // A validator plan requires a complex root element wrapping a model group child.
        // Simple-only roots or non-element terms cannot be lowered as a structured plan.
        let child_id = match &root_term.kind {
            // Apply root element leadingSkip and alignment before lowering its model group child.
            SemanticTermKind::ComplexElement { child_id, .. } => *child_id,
            SemanticTermKind::SimpleElement { .. } => {
                // Simple-element roots cannot host child sequences or choices in this plan;
                // report the root's length kind as the diagnostic reason.
                let root_len_kind = schema
                    .framing_plan(root_id)
                    .map_or(LengthKind::Implicit, |f| f.length_kind);
                return Err(single_reason_report(
                    root_id,
                    &root_term.name.local_name,
                    UnsupportedReason::UnsupportedLengthKind(root_len_kind),
                ));
            }
            _ => {
                // Groups, group refs, and choices are not valid standalone plan roots.
                return Err(single_reason_report(
                    root_id,
                    &root_term.name.local_name,
                    UnsupportedReason::MissingSemanticPlan(root_id),
                ));
            }
        };

        let mut ops = Vec::new();
        // Track running 0-based bit offset and compilation telemetry across the subtree.
        let mut cursor = 0usize;
        let mut skipped_field_count = 0usize;
        let mut checked_field_count = 0usize;

        // DFDL §12.1: root element leadingSkip and alignment precede its model group content.
        // Advancing `cursor` here guarantees every child op offset includes root framing.
        if root_term.framing.leading_skip_bits > 0 {
            cursor = cursor.saturating_add(root_term.framing.leading_skip_bits);
        }
        // Reject unsupported root alignment kinds (e.g. dynamic or unresolvable alignment).
        apply_alignment(
            &mut cursor,
            &root_term.framing,
            root_id,
            &root_term.name.local_name,
        )
        .map_err(|diag| CapabilityReport {
            profile: BackendProfile::PortableBinaryValidator,
            root_term_id: root_id,
            status: CapabilityStatus::Unsupported,
            supported_term_count: 0,
            guards: alloc::vec::Vec::new(),
            reasons: alloc::vec![diag],
        })?;

        let mut lower_ctx = LowerCtx {
            schema,
            live_slots: &live_slots,
            cursor,
            // Start with 0 verified bits so root-level leadingSkip/alignment are emitted as
            // checked skip ops by `sync_trailing_cursor` (`AUD-C01`).
            verified_cursor: 0,
            current_bit_order: root_term.framing.bit_order,
            out_ops: ops,
            skipped_count: skipped_field_count,
            checked_count: checked_field_count,
        };
        lower_term(&mut lower_ctx, child_id, false).map_err(|diag| CapabilityReport {
            profile: BackendProfile::PortableBinaryValidator,
            root_term_id: root_id,
            status: CapabilityStatus::Unsupported,
            supported_term_count: 0,
            guards: alloc::vec::Vec::new(),
            reasons: alloc::vec![diag],
        })?;
        // Guarantee ops cover every bit from 0 through the final exit cursor (including trailing
        // `leadingSkip` / alignment on empty complex elements or root-level framing, `AUD-C01`).
        lower_ctx.sync_trailing_cursor(root_id);
        cursor = lower_ctx.cursor;
        ops = lower_ctx.out_ops;
        skipped_field_count = lower_ctx.skipped_count;
        checked_field_count = lower_ctx.checked_count;

        // Derive conservative minimum and exact wire bit lengths from the top-level ops
        // and final exit cursor.
        let (min_wire_bits, exact_wire_bits) = compute_wire_bounds(&ops, cursor);

        Ok(Self {
            root_term_id: root_id,
            ops,
            min_wire_bits,
            exact_wire_bits,
            slot_count: live_slots.len(),
            skipped_field_count,
            checked_field_count,
            is_cursor_plan: false,
        })
    }

    /// Constructs a cursor-mode IPS v2 plan from `inspector_plan` lowering output.
    pub(crate) fn from_cursor_parts(
        root_term_id: NodeId,
        ops: Vec<ValidatorOp>,
        slot_count: usize,
        skipped_field_count: usize,
        checked_field_count: usize,
    ) -> Self {
        Self {
            root_term_id,
            ops,
            min_wire_bits: 0,
            exact_wire_bits: None,
            slot_count,
            skipped_field_count,
            checked_field_count,
            is_cursor_plan: true,
        }
    }

    /// Returns `true` when this plan uses cursor-relative IPS v2 instructions.
    #[inline]
    #[must_use]
    pub const fn is_cursor_plan(&self) -> bool {
        self.is_cursor_plan
    }

    /// Returns the root complex element `NodeId` of this validation plan.
    ///
    /// # Returns
    ///
    /// The `NodeId` passed to (or resolved by) `compile_subtree`.
    #[inline]
    #[must_use]
    pub const fn root_term_id(&self) -> NodeId {
        self.root_term_id
    }

    /// Returns the compiled top-level validation operations in execution order.
    ///
    /// # Returns
    ///
    /// Slice of `ValidatorOp` instructions representing the flattened subtree plan.
    #[inline]
    #[must_use]
    pub fn ops(&self) -> &[ValidatorOp] {
        &self.ops
    }

    /// Returns the minimum number of bits required across all execution paths.
    ///
    /// Runtime validation can reject inputs shorter than `min_wire_bits()` up front
    /// before executing individual operations.
    ///
    /// # Returns
    ///
    /// Minimum required wire length in bits.
    #[inline]
    #[must_use]
    pub const fn min_wire_bits(&self) -> usize {
        self.min_wire_bits
    }

    /// Returns the exact bit length when the message has a fixed layout across every path.
    ///
    /// # Returns
    ///
    /// `Some(bits)` when no choice alters total wire length; `None` when at least one
    /// `TaggedChoice` has branches with differing exit bit offsets.
    #[inline]
    #[must_use]
    pub const fn exact_wire_bits(&self) -> Option<usize> {
        self.exact_wire_bits
    }

    /// Returns the number of runtime `ValueSlotId` slots needed by `choiceDispatchKey` consumers.
    ///
    /// Callers allocate a fixed slice/vector of this length for slot retention during
    /// plan execution.
    ///
    /// # Returns
    ///
    /// Dense slot count (`0` when no `choiceDispatchKey` reads a prior element slot).
    #[inline]
    #[must_use]
    pub const fn slot_count(&self) -> usize {
        self.slot_count
    }

    /// Returns the number of scalar/array operations compiled to skip-only bounds checks
    /// (`ValidatorOp::SkipCheckedBits`).
    ///
    /// # Returns
    ///
    /// Count of lowered `SkipCheckedBits` operations (useful for telemetry and tests).
    #[inline]
    #[must_use]
    pub const fn skipped_field_count(&self) -> usize {
        self.skipped_field_count
    }

    /// Returns the number of scalar/array operations requiring value extraction or validation.
    ///
    /// # Returns
    ///
    /// Count of lowered `CheckScalar` and `FixedArrayLoop` operations.
    #[inline]
    #[must_use]
    pub const fn checked_field_count(&self) -> usize {
        self.checked_field_count
    }
}
