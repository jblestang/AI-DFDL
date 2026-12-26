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

extern crate alloc;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use dfdl_core::infoset::{DfdlSimpleType, DfdlValue};
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::kernel::state::ValueSlotId;
use dfdl_sir::semantic::{
    BackendProfile, CapabilityDiagnostic, CapabilityReport, CapabilityStatus, ChoiceParseDispatch,
    CompiledValidationPlan, ContentBoundary, ExprOrigin, FramingPlan, LoweredValidationConstraints,
    PhysicalCodecPlan, RuntimeValue, SemanticSchema, SemanticTerm, SemanticTermKind,
    UnsupportedReason,
};
use dfdl_sir::types::{BinaryBooleanRep, LengthKind, NodeId, OccursCountKind};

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

/// High-speed validation instruction generated by `ValidatorPlan::compile_subtree`.
///
/// Each variant represents a flattened, allocation-free validation step with static bit
/// offsets and precompiled constraints.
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
}

/// Compiled fixed-binary validation plan derived from validated Semantic IR.
///
/// Produced by `ValidatorPlan::compile` or `ValidatorPlan::compile_subtree` and
/// consumed by the portable binary validator runtime. Encapsulates the flat operation
/// stream, static wire length bounds, slot budget, and compile-time skip/check counts.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidatorPlan {
    /// Root complex element `NodeId` from which this plan was compiled.
    root_term_id: NodeId,
    /// Ordered top-level validation operations covering the entire subtree.
    ops: Vec<ValidatorOp>,
    /// Minimum number of wire bits required across all execution paths.
    min_wire_bits: usize,
    /// Exact wire bit length when every execution path consumes the same number of bits,
    /// or `None` when a `TaggedChoice` has branches of differing bit lengths.
    exact_wire_bits: Option<usize>,
    /// Total number of dense `ValueSlotId` slots allocated for `choiceDispatchKey` use.
    slot_count: usize,
    /// Count of scalar or array operations lowered to `ValidatorOp::SkipCheckedBits`.
    skipped_field_count: usize,
    /// Count of scalar or array operations lowered to `CheckScalar` or `FixedArrayLoop`.
    checked_field_count: usize,
    /// Precompiled 16-byte linear bytecode fast path lowered from `ops`.
    bytecode: crate::bytecode_vm::ValidatorBytecode,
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
        cursor = lower_ctx.cursor;
        ops = lower_ctx.out_ops;
        skipped_field_count = lower_ctx.skipped_count;
        checked_field_count = lower_ctx.checked_count;

        // Derive conservative minimum and exact wire bit lengths from the top-level ops
        // and final exit cursor.
        let (min_wire_bits, exact_wire_bits) = compute_wire_bounds(&ops, cursor);
        let bytecode = crate::bytecode_vm::ValidatorBytecode::compile(&ops, exact_wire_bits);

        Ok(Self {
            root_term_id: root_id,
            ops,
            min_wire_bits,
            exact_wire_bits,
            slot_count: live_slots.len(),
            skipped_field_count,
            checked_field_count,
            bytecode,
        })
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

    /// Returns the compact 16-byte linear bytecode program compiled from `ops`.
    #[inline]
    #[must_use]
    pub(crate) const fn bytecode(&self) -> &crate::bytecode_vm::ValidatorBytecode {
        &self.bytecode
    }

    /// Formats a full textual disassembly of this [`ValidatorPlan`], including summary
    /// metadata, high-level [`ValidatorOp`] instructions, the 16-byte linear bytecode tape,
    /// and any populated side-tables.
    ///
    /// Pass `Some(&schema)` to annotate instructions with DFDL element local names.
    #[must_use]
    pub fn disassemble(&self, schema: Option<&SemanticSchema>) -> alloc::string::String {
        use core::fmt::Write as _;

        let mut out = alloc::string::String::new();
        let root_name = schema
            .and_then(|s| s.semantic_term(self.root_term_id))
            .map_or("<root>", |t| t.name.local_name.as_str());
        let _ = writeln!(
            out,
            "=== ValidatorPlan Disassembly: {} (root_term_id={}) ===",
            root_name, self.root_term_id.0
        );
        let _ = writeln!(
            out,
            "  min_wire_bits   : {} ({} B)",
            self.min_wire_bits,
            self.min_wire_bits / 8
        );
        let _ = writeln!(
            out,
            "  exact_wire_bits : {:?}{}",
            self.exact_wire_bits,
            self.exact_wire_bits
                .map_or(alloc::string::String::new(), |b| alloc::format!(
                    " ({} B)",
                    b / 8
                ))
        );
        let _ = writeln!(out, "  slot_count      : {}", self.slot_count);
        let _ = writeln!(out, "  checked_fields  : {}", self.checked_field_count);
        let _ = writeln!(out, "  skipped_fields  : {}", self.skipped_field_count);
        let _ = writeln!(
            out,
            "\n=== Stage 1: High-Level ValidatorOp Stream ({} ops) ===",
            self.ops.len()
        );
        for (idx, op) in self.ops.iter().enumerate() {
            match op {
                ValidatorOp::SkipCheckedBits {
                    term_id,
                    bit_offset,
                    bit_length,
                } => {
                    let name = schema
                        .and_then(|s| s.semantic_term(*term_id))
                        .map_or("<term>", |t| t.name.local_name.as_str());
                    let _ = writeln!(
                        out,
                        "  [{:>2}] SkipCheckedBits  tid={:<3} {:<16} bits {:>3}..{:<3} (bytes {:>2}..{:<2}, {} B)",
                        idx,
                        term_id.0,
                        name,
                        bit_offset,
                        bit_offset.saturating_add(*bit_length),
                        bit_offset / 8,
                        bit_offset.saturating_add(*bit_length) / 8,
                        bit_length / 8
                    );
                }
                ValidatorOp::CheckScalar(sc) => {
                    let name = schema
                        .and_then(|s| s.semantic_term(sc.term_id))
                        .map_or("<term>", |t| t.name.local_name.as_str());
                    let _ = writeln!(
                        out,
                        "  [{:>2}] CheckScalar      tid={:<3} {:<16} bits {:>3}..{:<3} (bytes {:>2}..{:<2}) kind={:?} bo={:?} fixed={:?} enum={:?} range={:?} rep={:?} slot={:?}",
                        idx,
                        sc.term_id.0,
                        name,
                        sc.bit_offset,
                        sc.bit_offset.saturating_add(sc.bit_length),
                        sc.bit_offset / 8,
                        sc.bit_offset.saturating_add(sc.bit_length) / 8,
                        sc.wire_kind,
                        sc.byte_order,
                        sc.fixed,
                        sc.enumeration,
                        sc.range,
                        sc.rep_values,
                        sc.retain_slot
                    );
                }
                ValidatorOp::FixedArrayLoop {
                    term_id,
                    count,
                    start_bit_offset,
                    elem_bit_stride,
                    elem_op,
                } => {
                    let name = schema
                        .and_then(|s| s.semantic_term(*term_id))
                        .map_or("<term>", |t| t.name.local_name.as_str());
                    let _ = writeln!(
                        out,
                        "  [{:>2}] FixedArrayLoop   tid={:<3} {:<16} start_bit={} stride={} count={} elem_kind={:?}",
                        idx, term_id.0, name, start_bit_offset, elem_bit_stride, count, elem_op.wire_kind
                    );
                }
                ValidatorOp::TaggedChoice {
                    choice_term_id,
                    tag_source,
                    branches,
                } => {
                    let name = schema
                        .and_then(|s| s.semantic_term(*choice_term_id))
                        .map_or("<choice>", |t| t.name.local_name.as_str());
                    let _ = writeln!(
                        out,
                        "  [{:>2}] TaggedChoice     tid={:<3} {:<16} tag_source={:?} branches={}",
                        idx,
                        choice_term_id.0,
                        name,
                        tag_source,
                        branches.len()
                    );
                }
            }
        }
        let _ = writeln!(out);
        out.push_str(&self.bytecode.disassemble(schema, &self.ops));
        out
    }
}

/// Builds a single-diagnostic `CapabilityReport` marking `term_id` unsupported under
/// `BackendProfile::PortableBinaryValidator`.
///
/// Used for top-level structural errors detected before or outside `lower_term`.
///
/// # Arguments
///
/// * `term_id` - Schema `NodeId` of the failing term (also recorded as `root_term_id`).
/// * `name` - Local schema name of the term (or `"<missing>"` if unresolved).
/// * `reason` - Specific `UnsupportedReason` explaining why compilation failed.
///
/// # Returns
///
/// A `CapabilityReport` with `status: CapabilityStatus::Unsupported` and one diagnostic.
fn single_reason_report(
    term_id: NodeId,
    name: &str,
    reason: UnsupportedReason,
) -> CapabilityReport {
    CapabilityReport {
        profile: BackendProfile::PortableBinaryValidator,
        root_term_id: term_id,
        status: CapabilityStatus::Unsupported,
        supported_term_count: 0,
        guards: alloc::vec::Vec::new(),
        reasons: alloc::vec![CapabilityDiagnostic {
            term_id,
            term_name: alloc::string::String::from(name),
            reason,
        }],
    }
}

/// Scans the schema expression inventory and assigns dense `ValueSlotId` indices to all
/// scalar target nodes referenced by parsed `choiceDispatchKey` expressions.
///
/// # Arguments
///
/// * `schema` - Lowered `SemanticSchema` whose `expr_inventory()` lists all expressions
///   and resolved path dependencies.
///
/// # Returns
///
/// A `BTreeMap` mapping target `NodeId.0` (`u32`) to dense 0-based `ValueSlotId`s in
/// first-seen inventory order.
///
/// # Normative References
///
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`dfdl:choiceDispatchKey`)
fn collect_live_dispatch_slots(schema: &SemanticSchema) -> BTreeMap<u32, ValueSlotId> {
    let mut map = BTreeMap::new();
    // Iterate deterministically over the schema's expression inventory.
    for entry in schema.expr_inventory() {
        // Only parsed choiceDispatchKey expressions require runtime slot retention;
        // unparsed/constant or non-choice expressions do not allocate slots.
        if entry.origin == ExprOrigin::ChoiceDispatchKey && entry.parsed {
            for pref in &entry.deps.path_refs {
                for &tid in &pref.target_nodes {
                    // Deduplicate shared targets so a node read by multiple choices gets
                    // a single stable ValueSlotId.
                    if !map.contains_key(&tid.0) {
                        let slot = ValueSlotId(map.len() as u32);
                        map.insert(tid.0, slot);
                    }
                }
            }
        }
    }
    map
}

/// Computes `(min_wire_bits, exact_wire_bits)` from the lowered top-level `ops` and
/// final `exit_cursor`.
///
/// Scans top-level `ValidatorOp::TaggedChoice` operations to detect whether any choice
/// branch exits at a different bit offset than `exit_cursor` or another sibling branch.
///
/// # Arguments
///
/// * `ops` - Top-level lowered `ValidatorOp` slice.
/// * `exit_cursor` - Cumulative bit offset reached after lowering the root model group.
///
/// # Returns
///
/// `(min_bits, exact_bits)` in bits, where `exact_bits` is `Some(min_bits)` if there
/// are no choices or every branch ends at `exit_cursor`, and `None` otherwise.
/// Computes `(min_bits, exact_bits)` recursively across `ops`, descending into nested
/// `TaggedChoice` branch op lists so variable-length inner choices never yield a false
/// `exact_wire_bits = Some(...)` (`AUD-F12`).
fn compute_wire_bounds(ops: &[ValidatorOp], exit_cursor: usize) -> (usize, Option<usize>) {
    let mut min_bits = exit_cursor;
    let mut has_choice = false;
    let mut all_equal = true;
    for op in ops {
        if let ValidatorOp::TaggedChoice { branches, .. } = op {
            has_choice = true;
            let mut b_min = usize::MAX;
            let mut b_max = 0usize;
            // Recurse into each branch's op list to capture nested variable-length choices.
            for br in branches {
                let (br_min, br_exact) = compute_wire_bounds(&br.ops, br.end_bit_offset);
                b_min = b_min.min(br_min);
                b_max = b_max.max(br.end_bit_offset);
                if br_exact != Some(exit_cursor) {
                    all_equal = false;
                }
            }
            // Empty branch lists leave bounds untouched; non-empty choices narrow
            // min_bits and invalidate exact_wire_bits if branch lengths diverge.
            if !branches.is_empty() {
                min_bits = min_bits.min(b_min);
                if b_min != b_max || b_min != exit_cursor {
                    all_equal = false;
                }
            }
        }
    }
    // Exact length exists only when no choice exists or all branches align with exit_cursor.
    let exact = if !has_choice || all_equal {
        Some(min_bits)
    } else {
        None
    };
    (min_bits, exact)
}

/// Applies `dfdl:alignment` / `dfdl:alignmentKind` rules to the running bit `cursor`.
///
/// Under `AlignmentKind::Automatic`, advances `cursor` by `alignment_pad_bits(*cursor)`
/// bits. Under `AlignmentKind::Manual`, verifies that `*cursor` is already a multiple
/// of `framing.alignment_bits`, rejecting unaligned layouts at compile time.
///
/// # Arguments
///
/// * `cursor` - Mutable 0-based bit offset updated in place on automatic alignment.
/// * `framing` - Term `FramingPlan` providing `alignment_bits` and `alignment_kind`.
/// * `term_id` - Owning `NodeId` for error reporting.
/// * `name` - Local schema name for error diagnostics.
///
/// # Returns
///
/// `Ok(())` when alignment is satisfied or padding was applied.
///
/// # Errors
///
/// Returns `CapabilityDiagnostic` with `UnsupportedReason::UnalignedFramingOrSkip` when
/// `AlignmentKind::Manual` encounters an unaligned bit cursor.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and `alignmentKind`)
fn apply_alignment(
    cursor: &mut usize,
    framing: &FramingPlan,
    term_id: NodeId,
    name: &str,
) -> Result<(), CapabilityDiagnostic> {
    dfdl_sir::semantic::static_layout::apply_static_alignment(cursor, framing)
        .map(|_| ())
        .map_err(|_| CapabilityDiagnostic {
            term_id,
            term_name: alloc::string::String::from(name),
            reason: UnsupportedReason::UnalignedFramingOrSkip,
        })
}

/// Mutable lowering state threaded through recursive `lower_term` calls.
///
/// Bundles the immutable semantic schema reference, live choice-dispatch slot map,
/// current bit cursor, emitted validator instructions, and skipped/checked counters
/// to keep `lower_term`'s signature compact and panic-free.
struct LowerCtx<'a> {
    /// Source semantic schema IR being lowered.
    schema: &'a SemanticSchema,
    /// Map from `NodeId.0` to retained `ValueSlotId` for downstream `choiceDispatchKey`.
    live_slots: &'a BTreeMap<u32, ValueSlotId>,
    /// Current static bit offset within the input stream.
    cursor: usize,
    /// Active `dfdl:bitOrder` for GFD.240 §11.4 byte-boundary change validation (`AUD-02`).
    current_bit_order: BitOrder,
    /// Accumulated `ValidatorOp` instruction sequence.
    out_ops: Vec<ValidatorOp>,
    /// Count of unreferenced fields lowered to `SkipCheckedBits`.
    skipped_count: usize,
    /// Count of fields/arrays lowered to `CheckScalar` or `FixedArrayLoop`.
    checked_count: usize,
}

/// Recursively lowers a semantic term (`Sequence`, `GroupRef`, `ComplexElement`,
/// `SimpleElement`, or `Choice`) into flat `ValidatorOp` instructions.
///
/// Advances `ctx.cursor` (0-based bit offset) as framing skips, alignment padding, scalar
/// fields, arrays, and choice branches are lowered. Unreferenced, unconstrained
/// fixed integer/`xs:hexBinary` scalars (and aligned arrays thereof) are collapsed into
/// `ValidatorOp::SkipCheckedBits`.
///
/// # Arguments
///
/// * `ctx` - Mutable [`LowerCtx`] carrying schema IR, dispatch slots, cursor, and output ops.
/// * `node_id` - `NodeId` of the term currently being lowered.
/// * `has_trailing_siblings` - `true` when subsequent siblings exist in an enclosing sequence.
///
/// # Returns
///
/// `Ok(())` once `node_id` and its descendants have been lowered into `ctx.out_ops`.
///
/// # Errors
///
/// Returns `CapabilityDiagnostic` if a term is missing, has dynamic occurrence bounds,
/// violates manual alignment, uses unsupported choice dispatch, or has an unsupported
/// simple type / facet / dynamic property.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (`leadingSkip`, alignment)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence groups)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Group references)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice groups)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Fixed-count arrays)
fn lower_term(
    ctx: &mut LowerCtx<'_>,
    node_id: NodeId,
    has_trailing_siblings: bool,
) -> Result<(), CapabilityDiagnostic> {
    let schema = ctx.schema;
    let term = schema
        .semantic_term(node_id)
        .ok_or_else(|| CapabilityDiagnostic {
            term_id: node_id,
            term_name: alloc::string::String::from("<missing>"),
            reason: UnsupportedReason::MissingTerm(node_id),
        })?;
    let framing = &term.framing;

    // Resolve static occurrence count: only required singletons (1..=1) and fixed-count
    // arrays (min == max > 1 with Fixed or Implicit occursCountKind) are supported.
    let count_for_occ =
        |occ: &dfdl_sir::semantic::OccurrencePlan| -> Result<usize, CapabilityDiagnostic> {
            if occ.min_occurs == 1 && occ.max_occurs == Some(1) {
                Ok(1usize)
            } else if occ.min_occurs > 1
                && occ.max_occurs == Some(occ.min_occurs)
                && matches!(
                    occ.occurs_count_kind,
                    OccursCountKind::Fixed | OccursCountKind::Implicit
                )
            {
                Ok(occ.min_occurs)
            } else {
                Err(CapabilityDiagnostic {
                    term_id: node_id,
                    term_name: term.name.local_name.clone(),
                    reason: UnsupportedReason::VariableOrDynamicOccurs,
                })
            }
        };

    // Helper enforcing GFD.240 §11.4 byte-boundary check AFTER leadingSkip + alignment (`AUD-H04`).
    let check_bit_order_switch = |ctx: &mut LowerCtx<'_>| -> Result<(), CapabilityDiagnostic> {
        if !dfdl_sir::semantic::static_layout::check_static_bit_order_change(
            &mut ctx.current_bit_order,
            framing,
            ctx.cursor,
        ) {
            return Err(CapabilityDiagnostic {
                term_id: node_id,
                term_name: term.name.local_name.clone(),
                reason: UnsupportedReason::UnsupportedByteOrBitOrder,
            });
        }
        Ok(())
    };

    match &term.kind {
        SemanticTermKind::Sequence(seq_plan) => {
            // Apply sequence-level alignment before checking bitOrder switch and lowering members.
            apply_alignment(&mut ctx.cursor, framing, node_id, &term.name.local_name)?;
            check_bit_order_switch(ctx)?;
            let last_idx = seq_plan.members.len().saturating_sub(1);
            for (idx, mp) in seq_plan.members.iter().enumerate() {
                let member_has_trailing = has_trailing_siblings || idx < last_idx;
                lower_term(ctx, mp.member_id, member_has_trailing)?;
            }
            Ok(())
        }
        SemanticTermKind::GroupRef(gref) => {
            // Transparent group references bypass intermediate wrapper alignment and jump
            // directly to `ultimate_target`; non-transparent refs align first.
            let target = if gref.is_transparent {
                gref.ultimate_target
            } else {
                gref.immediate_target
            };
            if !gref.is_transparent {
                apply_alignment(&mut ctx.cursor, framing, node_id, &term.name.local_name)?;
            }
            check_bit_order_switch(ctx)?;
            lower_term(ctx, target, has_trailing_siblings)
        }
        SemanticTermKind::ComplexElement {
            child_id,
            occurrence,
            ..
        } => {
            // Fail-closed on explicit-length complex elements (`FixedBits`, `FixedChars`, `ExplicitExpr`, etc.):
            // allow `Implicit` and inherited `ExplicitUnspecified` (`AUD-02`).
            if !matches!(
                framing.content_boundary,
                ContentBoundary::Implicit | ContentBoundary::ExplicitUnspecified
            ) {
                return Err(CapabilityDiagnostic {
                    term_id: node_id,
                    term_name: term.name.local_name.clone(),
                    reason: UnsupportedReason::UnsupportedLengthKind(framing.length_kind),
                });
            }
            // Unroll fixed-count complex elements in place so each occurrence applies
            // its own leadingSkip, alignment, and child offsets statically.
            let count = count_for_occ(occurrence)?;
            for i in 0..count {
                // DFDL §12.1: leadingSkip precedes alignment fill on each element.
                if framing.leading_skip_bits > 0 {
                    ctx.cursor = ctx.cursor.saturating_add(framing.leading_skip_bits);
                }
                apply_alignment(&mut ctx.cursor, framing, node_id, &term.name.local_name)?;
                check_bit_order_switch(ctx)?;
                let occ_has_trailing = has_trailing_siblings || i.saturating_add(1) < count;
                lower_term(ctx, *child_id, occ_has_trailing)?;
            }
            Ok(())
        }
        SemanticTermKind::SimpleElement {
            simple_type,
            codec,
            occurrence,
            validation,
            ..
        } => {
            let count = count_for_occ(occurrence)?;
            // Reject fixed simple arrays with `leadingSkip > 0` (avoids dropping skip on
            // occurrences `1..count`, `AUD-02`).
            if count > 1 && framing.leading_skip_bits > 0 {
                return Err(CapabilityDiagnostic {
                    term_id: node_id,
                    term_name: term.name.local_name.clone(),
                    reason: UnsupportedReason::UnalignedFramingOrSkip,
                });
            }
            // Apply leadingSkip and alignment before checking bitOrder switch and occurrence 0.
            if framing.leading_skip_bits > 0 {
                ctx.cursor = ctx.cursor.saturating_add(framing.leading_skip_bits);
            }
            apply_alignment(&mut ctx.cursor, framing, node_id, &term.name.local_name)?;
            check_bit_order_switch(ctx)?;

            // Enforce 8-bit Mandatory Text Alignment before ASCII strings (`AUD-02`).
            let is_ascii_codec = matches!(codec, PhysicalCodecPlan::TextString { .. })
                || matches!(
                    codec,
                    PhysicalCodecPlan::RepType { wire_plan, .. }
                        if matches!(wire_plan.as_ref(), PhysicalCodecPlan::TextString { .. })
                );
            if is_ascii_codec && !ctx.cursor.is_multiple_of(8) {
                if framing.alignment_kind == dfdl_sir::types::AlignmentKind::Automatic {
                    let rem = ctx.cursor % 8;
                    ctx.cursor = ctx.cursor.saturating_add(8usize.saturating_sub(rem));
                } else {
                    return Err(CapabilityDiagnostic {
                        term_id: node_id,
                        term_name: term.name.local_name.clone(),
                        reason: UnsupportedReason::UnalignedFramingOrSkip,
                    });
                }
            }

            // Check whether a downstream choiceDispatchKey requires retaining this field.
            let retain_slot = ctx.live_slots.get(&node_id.0).copied();
            let scalar_template = build_scalar_op(
                ctx,
                term,
                *simple_type,
                framing,
                codec,
                validation,
                retain_slot,
            )?;
            let bit_len = scalar_template.bit_length;
            // `HexBinary` and `AsciiString` slice `input` by `abs_start / 8`, so require exact
            // byte alignment (`AUD-02`).
            if matches!(
                scalar_template.wire_kind,
                WireKind::HexBinary | WireKind::AsciiString
            ) && !ctx.cursor.is_multiple_of(8)
            {
                return Err(CapabilityDiagnostic {
                    term_id: node_id,
                    term_name: term.name.local_name.clone(),
                    reason: UnsupportedReason::UnalignedFramingOrSkip,
                });
            }
            // Only unreferenced, unconstrained Int and HexBinary scalars can be skipped
            // safely; Float/Bool/AsciiString have bit-pattern/encoding invariants to check.
            let can_skip = retain_slot.is_none()
                && matches!(
                    scalar_template.wire_kind,
                    WireKind::Int { .. } | WireKind::HexBinary
                )
                && scalar_template.fixed.is_none()
                && scalar_template.enumeration.is_none()
                && scalar_template.range.is_none()
                && scalar_template.rep_values.is_none();

            if count == 1 {
                // Singleton scalar: emit SkipCheckedBits if skip-eligible, else CheckScalar.
                if can_skip {
                    ctx.out_ops.push(ValidatorOp::SkipCheckedBits {
                        term_id: node_id,
                        bit_offset: ctx.cursor,
                        bit_length: bit_len,
                    });
                    ctx.skipped_count = ctx.skipped_count.saturating_add(1);
                } else {
                    ctx.out_ops.push(ValidatorOp::CheckScalar(scalar_template));
                    ctx.checked_count = ctx.checked_count.saturating_add(1);
                }
                ctx.cursor = ctx.cursor.saturating_add(bit_len);
                Ok(())
            } else if can_skip && framing.is_aligned(ctx.cursor.saturating_add(bit_len)) {
                // Fixed array where every element is skip-eligible and has zero inter-element
                // padding: collapse the entire array into one contiguous SkipCheckedBits op.
                let total_bits = bit_len.saturating_mul(count);
                ctx.out_ops.push(ValidatorOp::SkipCheckedBits {
                    term_id: node_id,
                    bit_offset: ctx.cursor,
                    bit_length: total_bits,
                });
                ctx.skipped_count = ctx.skipped_count.saturating_add(1);
                ctx.cursor = ctx.cursor.saturating_add(total_bits);
                Ok(())
            } else {
                // Fixed array requiring per-element checks or inter-element alignment padding.
                // Compute uniform per-element stride matching alignment if automatic.
                let mut elem_end = ctx.cursor.saturating_add(bit_len);
                apply_alignment(&mut elem_end, framing, node_id, &term.name.local_name)?;
                let elem_stride = elem_end.saturating_sub(ctx.cursor);
                if matches!(
                    scalar_template.wire_kind,
                    WireKind::HexBinary | WireKind::AsciiString
                ) && !elem_stride.is_multiple_of(8)
                {
                    return Err(CapabilityDiagnostic {
                        term_id: node_id,
                        term_name: term.name.local_name.clone(),
                        reason: UnsupportedReason::UnalignedFramingOrSkip,
                    });
                }
                // Store 0 as the relative offset in elem_op; the runtime adds i * elem_stride
                // to start_bit_offset on each iteration.
                let mut rel_template = scalar_template;
                rel_template.bit_offset = 0;
                ctx.out_ops.push(ValidatorOp::FixedArrayLoop {
                    term_id: node_id,
                    count,
                    start_bit_offset: ctx.cursor,
                    elem_bit_stride: elem_stride,
                    elem_op: rel_template,
                });
                ctx.checked_count = ctx.checked_count.saturating_add(1);
                // Do NOT add trailing alignment after the last array element (DFDL §12.1).
                ctx.cursor = ctx
                    .cursor
                    .saturating_add(elem_stride.saturating_mul(count.saturating_sub(1)))
                    .saturating_add(bit_len);
                Ok(())
            }
        }
        SemanticTermKind::Choice(choice_plan) => {
            // Align the cursor before checking bitOrder switch, lookahead offsets, or branch starts.
            apply_alignment(&mut ctx.cursor, framing, node_id, &term.name.local_name)?;
            check_bit_order_switch(ctx)?;

            // Resolve the integer discriminator source: either a bounded lookahead or a
            // previously retained scalar slot referenced by choiceDispatchKey.
            let tag_source = match &choice_plan.parse_dispatch {
                ChoiceParseDispatch::Direct {
                    lookahead: Some(la),
                    ..
                } => ChoiceTagSource::LookAheadBits {
                    bit_offset: ctx.cursor.saturating_add(la.offset_bits),
                    bit_count: la.bit_count,
                    bit_order: la.bit_order,
                    byte_order: la.byte_order,
                },
                ChoiceParseDispatch::Direct { .. } => {
                    // Locate the parsed ChoiceDispatchKey entry and ensure its AST is a direct
                    // path or `xs:string(<path>)` with no arithmetic/operator wrapper (`VAL-2`).
                    let entry = schema
                        .expr_plan(node_id)
                        .into_iter()
                        .flat_map(|ep| ep.expr_ids.iter().copied())
                        .filter_map(|eid| schema.expr_entry(eid))
                        .find(|e| e.origin == ExprOrigin::ChoiceDispatchKey && e.parsed)
                        .ok_or_else(|| CapabilityDiagnostic {
                            term_id: node_id,
                            term_name: term.name.local_name.clone(),
                            reason: UnsupportedReason::UnsupportedChoiceDispatch,
                        })?;
                    let is_direct_ast = entry
                        .ast
                        .as_ref()
                        .is_some_and(dfdl_sir::semantic::capability::is_direct_dispatch_key_ast);
                    if !is_direct_ast {
                        return Err(CapabilityDiagnostic {
                            term_id: node_id,
                            term_name: term.name.local_name.clone(),
                            reason: UnsupportedReason::UnsupportedChoiceDispatch,
                        });
                    }
                    let target_id = entry
                        .deps
                        .path_refs
                        .first()
                        .and_then(|pr| pr.target_nodes.first().copied())
                        .ok_or_else(|| CapabilityDiagnostic {
                            term_id: node_id,
                            term_name: term.name.local_name.clone(),
                            reason: UnsupportedReason::UnsupportedChoiceDispatch,
                        })?;
                    let slot = ctx.live_slots.get(&target_id.0).copied().ok_or_else(|| {
                        CapabilityDiagnostic {
                            term_id: node_id,
                            term_name: term.name.local_name.clone(),
                            reason: UnsupportedReason::UnsupportedChoiceDispatch,
                        }
                    })?;
                    ChoiceTagSource::Slot(slot)
                }
                ChoiceParseDispatch::Sequential { .. } => {
                    // Speculative sequential choice backtracking is not supported by this plan.
                    return Err(CapabilityDiagnostic {
                        term_id: node_id,
                        term_name: term.name.local_name.clone(),
                        reason: UnsupportedReason::UnsupportedChoiceDispatch,
                    });
                }
            };

            // Extract the direct-dispatch key map and key-range list.
            let mut branch_ops = Vec::with_capacity(choice_plan.branches.len());
            let (exact_key_map, key_ranges_list) = match &choice_plan.parse_dispatch {
                ChoiceParseDispatch::Direct {
                    exact_keys,
                    key_ranges,
                    ..
                } => (exact_keys, key_ranges),
                ChoiceParseDispatch::Sequential { .. } => {
                    return Err(CapabilityDiagnostic {
                        term_id: node_id,
                        term_name: term.name.local_name.clone(),
                        reason: UnsupportedReason::UnsupportedChoiceDispatch,
                    });
                }
            };

            for bp in &choice_plan.branches {
                // Collect and parse every exact integer key targeting this branch.
                let mut exact_keys = Vec::new();
                for (k_str, &target_bid) in exact_key_map {
                    if target_bid == bp.branch_id {
                        let trimmed = k_str.trim();
                        let parsed = trimmed.parse::<i128>().map_err(|_| CapabilityDiagnostic {
                            term_id: node_id,
                            term_name: term.name.local_name.clone(),
                            reason: UnsupportedReason::UnsupportedChoiceDispatch,
                        })?;
                        // Require canonical decimal string so `"01"` / `"+1"` are never conflated
                        // with `"1"` during integer dispatch (`AUD-H04`).
                        if trimmed != alloc::format!("{parsed}") {
                            return Err(CapabilityDiagnostic {
                                term_id: node_id,
                                term_name: term.name.local_name.clone(),
                                reason: UnsupportedReason::UnsupportedChoiceDispatch,
                            });
                        }
                        if !exact_keys.contains(&parsed) {
                            exact_keys.push(parsed);
                        }
                    }
                }
                // Fall back to the pre-extracted single-byte tag if no exact_keys matched.
                if exact_keys.is_empty() {
                    if let Some(tag) = bp.single_byte_tag {
                        exact_keys.push(i128::from(tag));
                    }
                }
                // Gather inclusive [min, max] integer key ranges targeting this branch.
                let mut key_ranges = Vec::new();
                for kr in key_ranges_list {
                    if kr.branch_id == bp.branch_id {
                        key_ranges.push((kr.min, kr.max));
                    }
                }

                // Lower each branch in an isolated cursor/op buffer starting at the shared
                // choice entry cursor, preserving accumulated skipped/checked counts and bitOrder.
                let mut branch_ctx = LowerCtx {
                    schema,
                    live_slots: ctx.live_slots,
                    cursor: ctx.cursor,
                    current_bit_order: ctx.current_bit_order,
                    out_ops: Vec::new(),
                    skipped_count: ctx.skipped_count,
                    checked_count: ctx.checked_count,
                };
                lower_term(&mut branch_ctx, bp.branch_id, has_trailing_siblings)?;
                if has_trailing_siblings && branch_ctx.current_bit_order != ctx.current_bit_order {
                    return Err(CapabilityDiagnostic {
                        term_id: node_id,
                        term_name: term.name.local_name.clone(),
                        reason: UnsupportedReason::UnsupportedByteOrBitOrder,
                    });
                }
                ctx.skipped_count = branch_ctx.skipped_count;
                ctx.checked_count = branch_ctx.checked_count;
                branch_ops.push(ChoiceBranchOps {
                    exact_keys,
                    key_ranges,
                    ops: branch_ctx.out_ops,
                    end_bit_offset: branch_ctx.cursor,
                });
            }

            // Variable-length choices (including nested choices) with trailing siblings cannot be
            // represented with a single static cursor offset (`VAL-1` / `AUD-F12`).
            let mut min_end = usize::MAX;
            let mut max_end = 0usize;
            let mut has_nested_var = false;
            for b in &branch_ops {
                let (b_min, b_exact) = compute_wire_bounds(&b.ops, b.end_bit_offset);
                min_end = min_end.min(b_min);
                max_end = max_end.max(b.end_bit_offset);
                if b_exact.is_none() {
                    has_nested_var = true;
                }
            }
            if branch_ops.is_empty() {
                min_end = ctx.cursor;
                max_end = ctx.cursor;
            }
            if has_trailing_siblings && (min_end != max_end || has_nested_var) {
                return Err(CapabilityDiagnostic {
                    term_id: node_id,
                    term_name: term.name.local_name.clone(),
                    reason: UnsupportedReason::UnsupportedChoiceDispatch,
                });
            }
            ctx.cursor = min_end;
            ctx.out_ops.push(ValidatorOp::TaggedChoice {
                choice_term_id: node_id,
                tag_source,
                branches: branch_ops,
            });
            Ok(())
        }
    }
}

/// Lowers a single scalar element's physical codec and XSD/DFDL validation constraints
/// into a self-contained `ScalarCheckOp`.
///
/// Unwraps `PhysicalCodecPlan::RepType` wrappers so the underlying wire decoder is used
/// for bit extraction while `dfdlx:repValues` and logical `fixed` constraints are
/// compiled alongside it.
///
/// # Arguments
///
/// * `term` - Owning `SemanticTerm` (used for diagnostics and `term.id`).
/// * `logical_type` - Logical `DfdlSimpleType` of the element.
/// * `framing` - Term `FramingPlan` providing `length_kind`, `byte_order`, and `bit_order`.
/// * `codec` - Lowered `PhysicalCodecPlan` for the element or its `repType`.
/// * `vplan` - Compiled validation plan holding `fixed_value` and restriction facets.
/// * `bit_offset` - Exact 0-based start bit offset in the active wire layout.
/// * `retain_slot` - Optional `ValueSlotId` if a downstream choice reads this scalar.
///
/// # Returns
///
/// A fully precompiled `ScalarCheckOp` ready for direct runtime execution.
///
/// # Errors
///
/// Returns `CapabilityDiagnostic` when:
/// - `byteOrder` is a dynamic expression rather than `RuntimeValue::Static`.
/// - `BinaryHex` or `TextString` lacks a static fixed bit length.
/// - The codec or logical facet values cannot be represented under the resolved `WireKind`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Simple types and facets)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary numbers)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`xs:element/@fixed`)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Facet constraints)
fn build_scalar_op(
    ctx: &LowerCtx<'_>,
    term: &SemanticTerm,
    logical_type: DfdlSimpleType,
    framing: &FramingPlan,
    codec: &PhysicalCodecPlan,
    vplan: &CompiledValidationPlan,
    retain_slot: Option<ValueSlotId>,
) -> Result<ScalarCheckOp, CapabilityDiagnostic> {
    let schema = ctx.schema;
    let bit_offset = ctx.cursor;
    let label = term.name.local_name.as_str();
    // Unwrap dfdlx:repType aliases to inspect the physical wire codec and wire simple type.
    let (wire_plan, wire_st) = match codec {
        PhysicalCodecPlan::RepType {
            rep_simple_type,
            wire_plan,
            ..
        } => (wire_plan.as_ref(), rep_simple_type.unwrap_or(logical_type)),
        other => (other, logical_type),
    };

    // Resolve bit width, static byte/bit ordering, and runtime WireKind decoder.
    let (bit_length, byte_order, bit_order, wire_kind) = match wire_plan {
        PhysicalCodecPlan::BinaryStandardInt {
            simple_type,
            signed,
            implicit_bits,
            explicit_bits,
            byte_order,
            bit_order,
            ..
        } => {
            // Portable validator plans require a statically resolved byte order.
            let RuntimeValue::Static(bo) = *byte_order else {
                return Err(CapabilityDiagnostic {
                    term_id: term.id,
                    term_name: alloc::string::String::from(label),
                    reason: UnsupportedReason::DynamicPropertyOrExpression("byteOrder"),
                });
            };
            // `simple_type` is validated against explicit bit width and 1-bit signed rule (`AUD-02`).
            let default_bits = match simple_type {
                DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte => 8,
                DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => 16,
                DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt => 32,
                DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong => 64,
                _ => usize::from(*implicit_bits),
            };
            let bits = explicit_bits.unwrap_or(usize::from(*implicit_bits));
            if bits == 0
                || bits > default_bits
                || (*signed && bits == 1 && schema.disallow_signed_integer_length_1bit())
            {
                return Err(CapabilityDiagnostic {
                    term_id: term.id,
                    term_name: alloc::string::String::from(label),
                    reason: UnsupportedReason::UnsupportedSimpleType(*simple_type),
                });
            }
            (bits, bo, *bit_order, WireKind::Int { signed: *signed })
        }
        PhysicalCodecPlan::BinaryFloat {
            is_double,
            explicit_bits,
            byte_order,
            bit_order,
            ..
        } => {
            let RuntimeValue::Static(bo) = *byte_order else {
                return Err(CapabilityDiagnostic {
                    term_id: term.id,
                    term_name: alloc::string::String::from(label),
                    reason: UnsupportedReason::DynamicPropertyOrExpression("byteOrder"),
                });
            };
            // IEEE 754 binary64 uses 64 bits; binary32 uses 32 bits. Reject mismatched explicit widths (`AUD-H04`).
            let (expected_bits, wk) = if *is_double {
                (64usize, WireKind::Float64)
            } else {
                (32usize, WireKind::Float32)
            };
            if explicit_bits.is_some_and(|eb| eb != expected_bits) {
                return Err(CapabilityDiagnostic {
                    term_id: term.id,
                    term_name: alloc::string::String::from(label),
                    reason: UnsupportedReason::UnsupportedSimpleType(wire_st),
                });
            }
            (expected_bits, bo, *bit_order, wk)
        }
        PhysicalCodecPlan::BinaryBoolean {
            true_rep,
            false_rep,
            explicit_bits,
            byte_order,
            bit_order,
            ..
        } => {
            let RuntimeValue::Static(bo) = *byte_order else {
                return Err(CapabilityDiagnostic {
                    term_id: term.id,
                    term_name: alloc::string::String::from(label),
                    reason: UnsupportedReason::DynamicPropertyOrExpression("byteOrder"),
                });
            };
            // DFDL §13.10: implicit binary boolean width defaults to 32 bits.
            (
                explicit_bits.unwrap_or(32),
                bo,
                *bit_order,
                WireKind::Bool {
                    true_rep: *true_rep,
                    false_rep: *false_rep,
                },
            )
        }
        PhysicalCodecPlan::BinaryHex {
            explicit_bits,
            byte_order,
            ..
        } => {
            // HexBinary requires an explicit static bit length in portable validator mode.
            let bits = explicit_bits.ok_or_else(|| CapabilityDiagnostic {
                term_id: term.id,
                term_name: alloc::string::String::from(label),
                reason: UnsupportedReason::UnsupportedLengthKind(framing.length_kind),
            })?;
            // Reject widths exceeding configured `max_hex_binary_length_in_bytes` tunable (`AUD-H04`).
            if let Some(max_bytes) = schema.max_hex_binary_length_in_bytes() {
                if bits.div_ceil(8) > max_bytes {
                    return Err(CapabilityDiagnostic {
                        term_id: term.id,
                        term_name: alloc::string::String::from(label),
                        reason: UnsupportedReason::UnsupportedLengthKind(framing.length_kind),
                    });
                }
            }
            let RuntimeValue::Static(bo) = *byte_order else {
                return Err(CapabilityDiagnostic {
                    term_id: term.id,
                    term_name: alloc::string::String::from(label),
                    reason: UnsupportedReason::DynamicPropertyOrExpression("byteOrder"),
                });
            };
            (bits, bo, framing.bit_order, WireKind::HexBinary)
        }
        PhysicalCodecPlan::TextString {
            fixed_bit_length,
            string_as_xml,
            ..
        } => {
            if *string_as_xml {
                return Err(CapabilityDiagnostic {
                    term_id: term.id,
                    term_name: alloc::string::String::from(label),
                    reason: UnsupportedReason::NonBinaryRepresentation,
                });
            }
            // Fixed-length plain ASCII strings require a statically known bit width.
            let bits = fixed_bit_length.ok_or_else(|| CapabilityDiagnostic {
                term_id: term.id,
                term_name: alloc::string::String::from(label),
                reason: UnsupportedReason::UnsupportedLengthKind(framing.length_kind),
            })?;
            // Under `encodingErrorPolicy="replace"`, bytes >= 0x80 decode to U+FFFD; decline
            // validator eligibility when `fixed` or `enumeration` facets must compare replaced text.
            let has_text_constraints = vplan
                .constraints
                .as_deref()
                .is_some_and(|c| c.fixed_value.is_some() || !c.enumeration().is_empty());
            if !framing.encoding_error_policy_error && has_text_constraints {
                return Err(CapabilityDiagnostic {
                    term_id: term.id,
                    term_name: alloc::string::String::from(label),
                    reason: UnsupportedReason::NonBinaryRepresentation,
                });
            }
            (
                bits,
                framing.byte_order,
                framing.bit_order,
                WireKind::AsciiString,
            )
        }
        _ => {
            return Err(CapabilityDiagnostic {
                term_id: term.id,
                term_name: alloc::string::String::from(label),
                reason: UnsupportedReason::UnsupportedSimpleType(wire_st),
            });
        }
    };

    let constraints = vplan.constraints.as_deref();
    // Fail-closed for `dfdlx:repType` elements that carry logical `@fixed`, numeric ranges, or a
    // narrowing logical `xs:enumeration` (one that rejects a reachable `repValues` logical label or
    // constrains an empty `repValues` table) so the general engine validates mapped logical values
    // (`AUD-02`). Standard `repType` enums where every `repValues` logical label is present in
    // `enumeration` remain eligible.
    if matches!(codec, PhysicalCodecPlan::RepType { .. }) {
        let has_logical_constraints = constraints.is_some_and(|c| {
            let has_fixed_or_range = c.fixed_value.is_some()
                || c.min_inclusive().is_some()
                || c.max_inclusive().is_some()
                || c.min_exclusive().is_some()
                || c.max_exclusive().is_some();
            if has_fixed_or_range {
                return true;
            }
            let enums = c.enumeration();
            if enums.is_empty() {
                return false;
            }
            let rv_num = c.rep_values_numeric();
            let rv_str = c.rep_values();
            if rv_num.is_empty() && rv_str.is_empty() {
                return true;
            }
            let num_narrowed = rv_num
                .iter()
                .any(|(_, logical)| !enums.iter().any(|e| e == logical));
            let str_narrowed = rv_str
                .iter()
                .any(|(logical, _)| !enums.iter().any(|e| e == logical));
            num_narrowed || str_narrowed
        });
        if has_logical_constraints {
            return Err(CapabilityDiagnostic {
                term_id: term.id,
                term_name: alloc::string::String::from(label),
                reason: UnsupportedReason::UnsupportedSimpleType(logical_type),
            });
        }
    }
    // Precompile `xs:element/@fixed` against the resolved WireKind.
    let fixed = constraints
        .and_then(|c| c.fixed_value.as_ref())
        .map(|dv| dfdl_val_to_scalar_const(dv, wire_kind))
        .transpose()
        .map_err(|()| CapabilityDiagnostic {
            term_id: term.id,
            term_name: alloc::string::String::from(label),
            reason: UnsupportedReason::UnsupportedSimpleType(logical_type),
        })?;

    // For dfdlx:repType elements, precompile the allowed integer wire codes (`repValues`).
    // Prefer pre-parsed numeric pairs (`rep_values_numeric`), falling back to parsing
    // raw string wire tokens when only lexical pairs are populated.
    let rep_values = if matches!(codec, PhysicalCodecPlan::RepType { .. }) {
        let mut rv = Vec::new();
        if let Some(c) = constraints {
            let rv_num = c.rep_values_numeric();
            if !rv_num.is_empty() {
                rv.reserve(rv_num.len());
                for &(wire_i, _) in rv_num {
                    rv.push(i128::from(wire_i));
                }
            } else {
                let rv_strs = c.rep_values();
                rv.reserve(rv_strs.len());
                for (_, rep_str) in rv_strs {
                    let parsed =
                        rep_str
                            .trim()
                            .parse::<i128>()
                            .map_err(|_| CapabilityDiagnostic {
                                term_id: term.id,
                                term_name: alloc::string::String::from(label),
                                reason: UnsupportedReason::UnsupportedSimpleType(logical_type),
                            })?;
                    rv.push(parsed);
                }
            }
        }
        Some(rv)
    } else {
        None
    };

    // Logical enumeration applies directly against parsed logical/wire representation when not RepType
    // (for RepType without separate logical enum restriction, enumeration mirrors rep_values).
    let enumeration = if !matches!(codec, PhysicalCodecPlan::RepType { .. }) {
        if wire_st == logical_type {
            if let Some(typed) = constraints
                .and_then(|c| c.typed_facets.as_deref())
                .and_then(|tf| tf.enumeration.as_deref())
            {
                Some(
                    typed
                        .iter()
                        .map(|entry| match entry {
                            dfdl_sir::semantic::LoweredFacetConst::Int(v) => ScalarConst::Int(*v),
                            dfdl_sir::semantic::LoweredFacetConst::Float(v) => {
                                ScalarConst::Float(*v)
                            }
                            dfdl_sir::semantic::LoweredFacetConst::Bool(v) => ScalarConst::Bool(*v),
                            dfdl_sir::semantic::LoweredFacetConst::Bytes(b) => {
                                ScalarConst::Bytes(b.to_vec())
                            }
                            dfdl_sir::semantic::LoweredFacetConst::Text(t) => {
                                ScalarConst::Text(t.to_vec())
                            }
                        })
                        .collect::<Vec<_>>(),
                )
            } else if let Some(raw_enums) = constraints
                .map(|c| c.enumeration())
                .filter(|e| !e.is_empty())
            {
                let mut enums = Vec::with_capacity(raw_enums.len());
                for raw in raw_enums {
                    enums.push(parse_facet_const(raw, wire_kind).map_err(|()| {
                        CapabilityDiagnostic {
                            term_id: term.id,
                            term_name: alloc::string::String::from(label),
                            reason: UnsupportedReason::UnsupportedSimpleType(logical_type),
                        }
                    })?);
                }
                Some(enums)
            } else {
                None
            }
        } else if let Some(raw_enums) = constraints
            .map(|c| c.enumeration())
            .filter(|e| !e.is_empty())
        {
            let mut enums = Vec::with_capacity(raw_enums.len());
            // Parse each lexical enumeration member into a WireKind-typed ScalarConst.
            for raw in raw_enums {
                enums.push(parse_facet_const(raw, wire_kind).map_err(|()| {
                    CapabilityDiagnostic {
                        term_id: term.id,
                        term_name: alloc::string::String::from(label),
                        reason: UnsupportedReason::UnsupportedSimpleType(logical_type),
                    }
                })?);
            }
            Some(enums)
        } else {
            None
        }
    } else {
        None
    };

    // Prefer pre-parsed SIR `typed_range` when physical type matches logical type; fall back to
    // lexical parsing for `dfdlx:repType` remappings or unlowered test constraints.
    let range = if wire_st == logical_type {
        if let Some(tr) = constraints
            .and_then(|c| c.typed_facets.as_deref())
            .and_then(|tf| tf.range)
        {
            Some(ScalarRange {
                min_i128_inc: tr.min_i128_inc,
                max_i128_inc: tr.max_i128_inc,
                min_i128_exc: tr.min_i128_exc,
                max_i128_exc: tr.max_i128_exc,
                min_f64_inc: tr.min_f64_inc,
                max_f64_inc: tr.max_f64_inc,
                min_f64_exc: tr.min_f64_exc,
                max_f64_exc: tr.max_f64_exc,
            })
        } else {
            constraints
                .map(|c| compile_scalar_range(c, wire_kind))
                .transpose()
                .map_err(|()| CapabilityDiagnostic {
                    term_id: term.id,
                    term_name: alloc::string::String::from(label),
                    reason: UnsupportedReason::UnsupportedSimpleType(logical_type),
                })?
                .flatten()
        }
    } else {
        constraints
            .map(|c| compile_scalar_range(c, wire_kind))
            .transpose()
            .map_err(|()| CapabilityDiagnostic {
                term_id: term.id,
                term_name: alloc::string::String::from(label),
                reason: UnsupportedReason::UnsupportedSimpleType(logical_type),
            })?
            .flatten()
    };

    Ok(ScalarCheckOp {
        term_id: term.id,
        bit_offset,
        bit_length,
        byte_order,
        bit_order,
        wire_kind,
        retain_slot,
        fixed,
        enumeration,
        range,
        rep_values,
        error_on_non_ascii: framing.encoding_error_policy_error,
    })
}

/// Converts a pre-parsed `DfdlValue` (such as `xs:element/@fixed`) into a `ScalarConst`
/// compatible with `wire_kind`.
///
/// # Arguments
///
/// * `val` - Typed or lexical `DfdlValue` extracted from schema constraints.
/// * `wire_kind` - Target physical `WireKind` used to normalize the constant.
///
/// # Returns
///
/// `Ok(ScalarConst)` matching `wire_kind`.
///
/// # Errors
///
/// Returns `Err(())` if `val` cannot be coerced or parsed into the target `wire_kind`
/// (e.g., non-hex string for `HexBinary` or mismatched variant).
fn dfdl_val_to_scalar_const(val: &DfdlValue, wire_kind: WireKind) -> Result<ScalarConst, ()> {
    if let DfdlValue::String(s) = val {
        return parse_facet_const(s, wire_kind);
    }
    match wire_kind {
        WireKind::Int { .. } => match val {
            // Widen all signed and unsigned integer DfdlValue variants losslessly to i128.
            DfdlValue::Byte(v) => Ok(ScalarConst::Int(i128::from(*v))),
            DfdlValue::UnsignedByte(v) => Ok(ScalarConst::Int(i128::from(*v))),
            DfdlValue::Short(v) => Ok(ScalarConst::Int(i128::from(*v))),
            DfdlValue::UnsignedShort(v) => Ok(ScalarConst::Int(i128::from(*v))),
            DfdlValue::Int(v) => Ok(ScalarConst::Int(i128::from(*v))),
            DfdlValue::UnsignedInt(v) => Ok(ScalarConst::Int(i128::from(*v))),
            DfdlValue::Long(v) => Ok(ScalarConst::Int(i128::from(*v))),
            DfdlValue::UnsignedLong(v) => Ok(ScalarConst::Int(i128::from(*v))),
            _ => Err(()),
        },
        WireKind::Float32 => match val {
            // Match single-precision IEEE 754 rounding so `0.1f32` matches `fixed="0.1"`.
            DfdlValue::Float(v) => Ok(ScalarConst::Float(f64::from(*v))),
            DfdlValue::Double(v) => Ok(ScalarConst::Float(f64::from(*v as f32))),
            _ => Err(()),
        },
        WireKind::Float64 => match val {
            DfdlValue::Float(v) => Ok(ScalarConst::Float(f64::from(*v))),
            DfdlValue::Double(v) => Ok(ScalarConst::Float(*v)),
            _ => Err(()),
        },
        WireKind::Bool { .. } => match val {
            DfdlValue::Boolean(b) => Ok(ScalarConst::Bool(*b)),
            _ => Err(()),
        },
        WireKind::HexBinary => match val {
            DfdlValue::HexBinary(bytes) => Ok(ScalarConst::Bytes(bytes.clone())),
            _ => Err(()),
        },
        WireKind::AsciiString => Err(()),
    }
}

/// Parses a raw XSD `enumeration` facet lexical string into a `ScalarConst` matching
/// `wire_kind`.
///
/// Trims leading/trailing whitespace for numeric, boolean, and hex types, while
/// preserving exact raw bytes for `WireKind::AsciiString`.
///
/// # Arguments
///
/// * `raw` - Raw lexical facet string from `LoweredValidationConstraints::enumeration()`.
/// * `wire_kind` - Target physical `WireKind` governing lexical parsing.
///
/// # Returns
///
/// `Ok(ScalarConst)` when `raw` is valid in the target lexical space.
///
/// # Errors
///
/// Returns `Err(())` if parsing fails for integers, floats, booleans, or hex strings.
fn parse_facet_const(raw: &str, wire_kind: WireKind) -> Result<ScalarConst, ()> {
    let s = raw.trim();
    match wire_kind {
        WireKind::Int { .. } => s.parse::<i128>().map(ScalarConst::Int).map_err(|_| ()),
        WireKind::Float32 => dfdl_sir::common::parse_bound_f32(s)
            .map(|v| ScalarConst::Float(f64::from(v)))
            .ok_or(()),
        WireKind::Float64 => dfdl_sir::common::parse_bound_f64(s)
            .map(ScalarConst::Float)
            .ok_or(()),
        WireKind::Bool { .. } => match s {
            // Support both canonical ("true"/"false") and numeric ("1"/"0") XSD boolean tokens.
            "true" | "1" => Ok(ScalarConst::Bool(true)),
            "false" | "0" => Ok(ScalarConst::Bool(false)),
            _ => Err(()),
        },
        WireKind::HexBinary => decode_hex_str(s).map(ScalarConst::Bytes),
        // Preserve exact untrimmed bytes for string enumeration matching.
        WireKind::AsciiString => Ok(ScalarConst::Text(raw.as_bytes().to_vec())),
    }
}

/// Compiles XSD inclusive/exclusive numeric range facets (`minInclusive`,
/// `maxInclusive`, `minExclusive`, `maxExclusive`) into a `ScalarRange`.
///
/// # Arguments
///
/// * `facets` - Lowered XSD/DFDL validation constraints for the scalar element.
/// * `wire_kind` - Physical `WireKind` (`Int`, `Float32`, or `Float64` when bounds exist).
///
/// # Returns
///
/// `Ok(Some(range))` when at least one numeric bound is active, or `Ok(None)` when no
/// range facets are declared.
///
/// # Errors
///
/// Returns `Err(())` if range facets are attached to a non-numeric `WireKind` or if any
/// bound string fails `i128`/`f64` parsing.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Numeric range facets)
fn compile_scalar_range(
    facets: &LoweredValidationConstraints,
    wire_kind: WireKind,
) -> Result<Option<ScalarRange>, ()> {
    // Fast path: skip allocation/parsing when no range facets are declared.
    if facets.min_inclusive().is_none()
        && facets.max_inclusive().is_none()
        && facets.min_exclusive().is_none()
        && facets.max_exclusive().is_none()
    {
        return Ok(None);
    }
    let mut range = ScalarRange::default();
    match wire_kind {
        WireKind::Int { .. } => {
            // Trim whitespace around lexical integer bounds and parse into signed i128.
            if let Some(v) = facets.min_inclusive() {
                range.min_i128_inc = Some(v.trim().parse::<i128>().map_err(|_| ())?);
            }
            if let Some(v) = facets.max_inclusive() {
                range.max_i128_inc = Some(v.trim().parse::<i128>().map_err(|_| ())?);
            }
            if let Some(v) = facets.min_exclusive() {
                range.min_i128_exc = Some(v.trim().parse::<i128>().map_err(|_| ())?);
            }
            if let Some(v) = facets.max_exclusive() {
                range.max_i128_exc = Some(v.trim().parse::<i128>().map_err(|_| ())?);
            }
        }
        WireKind::Float32 => {
            // Parse lexical bounds as XSD `xs:float` (supporting `INF`/`-INF`/`NaN`) first.
            if let Some(v) = facets.min_inclusive() {
                range.min_f64_inc = Some(f64::from(
                    dfdl_sir::common::parse_bound_f32(v).ok_or(())?,
                ));
            }
            if let Some(v) = facets.max_inclusive() {
                range.max_f64_inc = Some(f64::from(
                    dfdl_sir::common::parse_bound_f32(v).ok_or(())?,
                ));
            }
            if let Some(v) = facets.min_exclusive() {
                range.min_f64_exc = Some(f64::from(
                    dfdl_sir::common::parse_bound_f32(v).ok_or(())?,
                ));
            }
            if let Some(v) = facets.max_exclusive() {
                range.max_f64_exc = Some(f64::from(
                    dfdl_sir::common::parse_bound_f32(v).ok_or(())?,
                ));
            }
        }
        WireKind::Float64 => {
            // Parse lexical bounds as XSD `xs:double` (supporting `INF`/`-INF`/`NaN`).
            if let Some(v) = facets.min_inclusive() {
                range.min_f64_inc = Some(dfdl_sir::common::parse_bound_f64(v).ok_or(())?);
            }
            if let Some(v) = facets.max_inclusive() {
                range.max_f64_inc = Some(dfdl_sir::common::parse_bound_f64(v).ok_or(())?);
            }
            if let Some(v) = facets.min_exclusive() {
                range.min_f64_exc = Some(dfdl_sir::common::parse_bound_f64(v).ok_or(())?);
            }
            if let Some(v) = facets.max_exclusive() {
                range.max_f64_exc = Some(dfdl_sir::common::parse_bound_f64(v).ok_or(())?);
            }
        }
        // Range facets on non-numeric wire types (Bool, HexBinary, AsciiString) are unsupported.
        _ => return Err(()),
    }
    // Collapse back to None if no bound survived parsing.
    Ok(range.is_active().then_some(range))
}

/// Decodes an even-length hexadecimal string (case-insensitive) into raw bytes.
///
/// Used when compiling `xs:hexBinary` `fixed` and `enumeration` facet constants.
///
/// # Arguments
///
/// * `s` - Trimmed hexadecimal string (must have even byte length).
///
/// # Returns
///
/// `Ok(Vec<u8>)` containing the decoded octets (high nibble first per byte pair).
///
/// # Errors
///
/// Returns `Err(())` if `s` has an odd length or contains any non-hexadecimal byte.
fn decode_hex_str(s: &str) -> Result<Vec<u8>, ()> {
    dfdl_core::util::decode_hex_bytes(s).map_err(|_| ())
}
