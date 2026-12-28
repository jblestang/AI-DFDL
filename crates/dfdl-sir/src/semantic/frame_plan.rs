//! Flat pre-compiled frame execution plans (`DirectFramePlan`) for 1-pass `InfosetArena` I/O.
//!
//! # Architecture Role
//!
//! Compiles eligible fixed-width byte-aligned schemas (straight-line binary records, single-frame
//! `dfdlx:lookAhead(0, 8)` choices with static `fillByte`, structured branches with nested
//! implicit containers, `occursCount="{ ../count }"` arrays, and `outputValueCalc="{ fn:count(../item) }"`
//! headers, plus repeated-frame wrappers guarded solely by
//! `<dfdl:discriminator testKind="pattern" testPattern="."/>`) into compact flat plans stored
//! behind `Option<Box<DirectFramePlan>>` on [`SemanticSchema`].
//!
//! This eliminates:
//! - Recursive `DirectArenaParser` / `DirectArenaUnparser` tree traversal per frame.
//! - Double-pass `FixedBinarySequencePlan` + adapter overhead on fixed binary branches.
//! - Duplicate DFDL runtime semantics between `arena.rs` and the general `ParserEngine` / `UnparserEngine`.
//!
//! # Key Invariants
//!
//! - **Strict opt-in gate**: `DirectFramePlan::try_compile` runs only when both
//!   `DIRECT_ARENA_PARSE` and `DIRECT_ARENA_UNPARSE` capability bits hold, guaranteeing that all
//!   general framing, hidden-group, escape-scheme, and expression exclusions already succeeded.
//! - **Exact bit/byte parity**: Every operation is byte-aligned MSB-first with precomputed
//!   `byte_len` values (`<= u16::MAX`). Uncompiled choice branches remain marked
//!   [`FRAME_BRANCH_FALLBACK`] so callers fall back cleanly to the general engines.
//! - **Schema size budget**: Stored behind `Option<Box<DirectFramePlan>>` so
//!   `size_of::<SemanticSchema>()` stays at `568 B <= 600 B`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and `fillByte`)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary numbers)
//! - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary booleans)
//! - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Packed-BCD calendars)
//! - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (Choice dispatch)
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCount` / implicit arrays)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`outputValueCalc`)

extern crate alloc;
use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::types::{
    BinaryCalendarRep, BinaryFloatRep, NodeId, OccursCountKind, SequenceKind, TextJustification,
    TextPadKind, TextTrimKind,
};
use dfdl_core::encoding::EncodingKind;
use dfdl_core::io::{BitOrder, ByteOrder};
use dfdl_infoset::DfdlSimpleType;

use super::arena_eligibility::{
    decode_single_ascii_pad_byte, extract_bool_reps_sir, extract_ovc_count_sibling_local,
    extract_parent_sibling_local, has_dot_pattern_discriminator_only, static_ascii_initiator,
    unprefixed_sibling_path_ok,
};
use super::calendar::{BcdFieldKind, CalendarPlanId};
use super::choice::{ChoiceParseDispatch, ChoiceUnparseMatch};
use super::codec::PhysicalCodecPlan;
use super::expr_plan::{ExprOrigin, RuntimeValue};
use super::framing::ContentBoundary;
use super::lowering::{SemanticSchema, SemanticTerm, SemanticTermKind};
use super::sequence::{FixedBinaryScalarCodec, FixedBinarySequencePlan};

/// Maximum single-frame byte width eligible for stack-buffered unparse (`[0u8; 256]`).
pub const MAX_STACK_FRAME_BYTES: usize = 256;

/// Maximum number of scalar count registers available inside one [`DirectBranchBody::Program`].
pub const MAX_FRAME_COUNT_REGS: usize = 4;

/// Maximum nested implicit container depth inside one [`DirectBranchBody::Program`].
pub const MAX_FRAME_CONTAINER_DEPTH: usize = 8;

/// `DirectFramePlan::byte_lut` sentinel denoting a valid choice branch not compiled into
/// `DirectFramePlan::branches` (delegated to the general engine).
pub const FRAME_BRANCH_FALLBACK: u8 = 0xFE;

/// `DirectFramePlan::byte_lut` sentinel denoting a dispatch byte with no matching branch.
pub const FRAME_BRANCH_INVALID: u8 = 0xFF;

/// Flat byte-aligned scalar codec specialization for 1-pass `DirectFramePlan` execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlignedFieldKind {
    /// 1-byte unsigned integer (`xs:unsignedByte`).
    U8,
    /// 1-byte signed integer (`xs:byte`).
    I8,
    /// 2-byte big-endian unsigned integer (`xs:unsignedShort`).
    U16Be,
    /// 2-byte little-endian unsigned integer (`xs:unsignedShort`).
    U16Le,
    /// 2-byte big-endian signed integer (`xs:short`).
    I16Be,
    /// 2-byte little-endian signed integer (`xs:short`).
    I16Le,
    /// 4-byte big-endian unsigned integer (`xs:unsignedInt`).
    U32Be,
    /// 4-byte little-endian unsigned integer (`xs:unsignedInt`).
    U32Le,
    /// 4-byte big-endian signed integer (`xs:int`).
    I32Be,
    /// 4-byte little-endian signed integer (`xs:int`).
    I32Le,
    /// 8-byte big-endian unsigned integer (`xs:unsignedLong`).
    U64Be,
    /// 8-byte little-endian unsigned integer (`xs:unsignedLong`).
    U64Le,
    /// 8-byte big-endian signed integer (`xs:long`).
    I64Be,
    /// 8-byte little-endian signed integer (`xs:long`).
    I64Le,
    /// 4-byte big-endian IEEE-754 float (`xs:float`).
    F32Be,
    /// 4-byte little-endian IEEE-754 float (`xs:float`).
    F32Le,
    /// 8-byte big-endian IEEE-754 double (`xs:double`).
    F64Be,
    /// 8-byte little-endian IEEE-754 double (`xs:double`).
    F64Le,
    /// 1-byte binary `xs:boolean` with optional single-byte `true`/`false` representations.
    Bool1 {
        /// Wire byte matching `true` (`None` if unspecified).
        true_rep: Option<u8>,
        /// Wire byte matching `false` (`None` if unspecified).
        false_rep: Option<u8>,
    },
    /// Multi-byte aligned binary `xs:boolean` (`2` or `4` bytes).
    BoolWide {
        /// Wire width in bytes (`2` or `4`).
        byte_len: u8,
        /// `true` for little-endian wire order; `false` for big-endian.
        little_endian: bool,
        /// Optional validated `true` representation.
        true_rep: Option<u64>,
        /// Optional validated `false` representation.
        false_rep: Option<u64>,
    },
    /// Fixed-length ASCII `xs:string` with optional single-byte pad trim/fill policy.
    AsciiFixed {
        /// Exact wire byte length (`>= 1`).
        byte_len: u16,
        /// `true` when `encodingErrorPolicy="replace"`.
        replace_invalid: bool,
        /// Optional pad byte stripped on parse (`textTrimKind="padChar"`).
        trim_pad_byte: Option<u8>,
        /// Optional pad byte emitted on unparse (`textPadKind="padChar"`).
        pad_byte: Option<u8>,
        /// Justification controlling directional trimming/padding.
        justification: TextJustification,
    },
    /// Specialized 3-byte strict packed-BCD `xs:time` (`hhmmss` or `HHmmss`).
    BcdTimeHms3 {
        /// `true` for 12-hour `hhmmss` (`01..=12`, mapping `12 -> 00`); `false` for 24-hour `HHmmss`.
        is_12h: bool,
    },
    /// General strict packed-BCD calendar (`xs:date`, `xs:time`, `xs:dateTime`) backed by `CalendarPlan`.
    BcdCalendar {
        /// Target calendar simple type.
        simple_type: DfdlSimpleType,
        /// Exact wire byte length (`1..=8`).
        byte_len: u8,
        /// Pooled `CalendarPlanId` holding the precompiled `BcdNumericLayout`.
        calendar_id: CalendarPlanId,
    },
}

/// Returns `true` when `kind` is a byte-aligned signed or unsigned integer scalar.
#[inline]
#[must_use]
const fn is_aligned_int_kind(kind: AlignedFieldKind) -> bool {
    matches!(
        kind,
        AlignedFieldKind::U8
            | AlignedFieldKind::I8
            | AlignedFieldKind::U16Be
            | AlignedFieldKind::U16Le
            | AlignedFieldKind::I16Be
            | AlignedFieldKind::I16Le
            | AlignedFieldKind::U32Be
            | AlignedFieldKind::U32Le
            | AlignedFieldKind::I32Be
            | AlignedFieldKind::I32Le
            | AlignedFieldKind::U64Be
            | AlignedFieldKind::U64Le
            | AlignedFieldKind::I64Be
            | AlignedFieldKind::I64Le
    )
}

/// One flat, byte-aligned scalar field operation inside a [`DirectBranchBody::Fixed`] plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlignedFieldOp {
    /// Target simple element `NodeId` (matches `ArenaNameId(term_id.0)` when arena is bound).
    pub term_id: NodeId,
    /// Pre-classified byte-aligned scalar codec.
    pub kind: AlignedFieldKind,
    /// Number of consecutive occurrences (`>= 1`).
    pub repeat_count: u16,
    /// Byte length of one occurrence (`>= 1`).
    pub byte_len: u16,
    /// 0-based byte offset from the start of the branch payload (after any initiator byte).
    pub payload_offset: u16,
}

/// One bytecode instruction inside a structured [`DirectBranchBody::Program`] plan.
///
/// Supports nested implicit containers, scalar/fixed-repeat fields, dynamic sibling-driven
/// `occursCount="{ ../<local> }"` arrays, and `outputValueCalc="{ fn:count(../<local>) }"`
/// header counts without falling back to the recursive arena engines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameOp {
    /// Opens an implicit-length non-nillable complex container element.
    BeginContainer {
        /// Container element `NodeId`.
        term_id: NodeId,
    },
    /// Closes the most recently opened complex container element.
    EndContainer {
        /// Container element `NodeId` matching the paired [`Self::BeginContainer`].
        term_id: NodeId,
    },
    /// Decodes or encodes one or more consecutive fixed-count occurrences of a byte-aligned scalar.
    ScalarField {
        /// Target simple element `NodeId`.
        term_id: NodeId,
        /// Pre-classified byte-aligned scalar codec.
        kind: AlignedFieldKind,
        /// Number of consecutive occurrences (`>= 1`).
        repeat_count: u16,
        /// Byte length of one occurrence (`>= 1`).
        byte_len: u16,
        /// Optional register slot receiving this scalar's integer value on parse for a later
        /// [`Self::DynRepeatField`].
        store_count_reg: Option<u8>,
        /// Optional sibling element `NodeId` counted on unparse for `fn:count(../<local>)`.
        ovc_count_target: Option<NodeId>,
    },
    /// Decodes `regs[count_reg]` occurrences on parse, or encodes all consecutive matching
    /// infoset children on unparse (GFD.240 §16.1.4).
    DynRepeatField {
        /// Target simple array element `NodeId`.
        term_id: NodeId,
        /// Pre-classified byte-aligned scalar codec.
        kind: AlignedFieldKind,
        /// Byte length of one occurrence (`>= 1`).
        byte_len: u16,
        /// Register index (`0..MAX_FRAME_COUNT_REGS`) holding the parsed occurrence count.
        count_reg: u8,
        /// Declared `minOccurs` enforced on unparse when zero children are present.
        min_occurs: u16,
    },
}

/// Execution body of one compiled branch inside [`DirectFramePlan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectBranchBody {
    /// Zero-branch, fixed-offset scalar sequence (eligible for 1-pass `ArenaChildBatch` writes).
    Fixed {
        /// Exact byte length of `fields` (excluding `initiator` and trailing `fill_byte`).
        payload_bytes: usize,
        /// Total number of leaf `ArenaNode` elements emitted by this branch.
        total_occurrences: usize,
        /// Maximum `repeat_count` of any single field op (for O(1) `max_array_occurrences` checking).
        max_repeat_count: u16,
        /// Flat sequence of byte-aligned field operations in wire and infoset order.
        fields: Box<[AlignedFieldOp]>,
    },
    /// Structured byte-aligned program supporting nested containers, `occursCount="{ ../<local> }"`,
    /// and `outputValueCalc="{ fn:count(../<local>) }"`.
    Program {
        /// Minimum fixed payload bytes required by non-dynamic fields (excluding `initiator`).
        min_payload_bytes: usize,
        /// Maximum static `repeat_count` of any fixed field op in `ops`.
        max_repeat_count: u16,
        /// Maximum additional nesting depth opened by `BeginContainer` ops inside this branch.
        extra_nesting_depth: u8,
        /// Flat sequence of [`FrameOp`] bytecode instructions.
        ops: Box<[FrameOp]>,
    },
}

/// Pre-compiled flat execution plan for one branch (or straight-line root sequence).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectBranchPlan {
    /// Branch `ComplexElement` `NodeId` (or frame `NodeId` for branchless plans).
    pub branch_term_id: NodeId,
    /// Optional single-byte ASCII `dfdl:initiator` preceding the payload bytes.
    pub initiator: Option<u8>,
    /// Compiled fixed-offset or structured bytecode body.
    pub body: DirectBranchBody,
}

impl DirectBranchPlan {
    /// Returns the exact payload byte length when `self.body` is [`DirectBranchBody::Fixed`].
    #[inline]
    #[must_use]
    pub const fn fixed_payload_bytes(&self) -> Option<usize> {
        match self.body {
            DirectBranchBody::Fixed { payload_bytes, .. } => Some(payload_bytes),
            DirectBranchBody::Program { .. } => None,
        }
    }

    /// Returns the minimum payload byte length required by this branch (excluding `initiator`).
    #[inline]
    #[must_use]
    pub const fn min_payload_bytes(&self) -> usize {
        match self.body {
            DirectBranchBody::Fixed { payload_bytes, .. } => payload_bytes,
            DirectBranchBody::Program {
                min_payload_bytes, ..
            } => min_payload_bytes,
        }
    }

    /// Returns the maximum static repeat count across fixed field ops in this branch.
    #[inline]
    #[must_use]
    pub const fn max_repeat_count(&self) -> u16 {
        match self.body {
            DirectBranchBody::Fixed {
                max_repeat_count, ..
            }
            | DirectBranchBody::Program {
                max_repeat_count, ..
            } => max_repeat_count,
        }
    }

    /// Returns the extra complex nesting depth opened inside this branch (`0` for `Fixed`).
    #[inline]
    #[must_use]
    pub const fn extra_nesting_depth(&self) -> u8 {
        match self.body {
            DirectBranchBody::Fixed { .. } => 0,
            DirectBranchBody::Program {
                extra_nesting_depth,
                ..
            } => extra_nesting_depth,
        }
    }
}

/// Repetition bounds for a repeated-frame wrapper element (such as `fakeTDLFile`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectFrameRepeat {
    /// Declared `minOccurs` on the repeating frame element.
    pub min_occurs: usize,
    /// Declared `maxOccurs` (`None` when unbounded).
    pub max_occurs: Option<usize>,
}

/// Pre-compiled 1-pass frame execution plan attached to [`SemanticSchema`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectFramePlan {
    /// Outer root element `NodeId`.
    pub root_term_id: NodeId,
    /// Repeating or single frame element `NodeId` (equals `root_term_id` for single-frame plans).
    pub frame_term_id: NodeId,
    /// Present when `root_term_id` wraps a `testPattern="."` repeating array of `frame_term_id`.
    pub frame_repeat: Option<DirectFrameRepeat>,
    /// Fixed explicit frame width in bytes when padded with `fill_byte`; `None` for implicit frames.
    pub frame_bytes: Option<usize>,
    /// Static `dfdl:fillByte` emitted after branch payload bytes when `frame_bytes` is `Some`.
    pub fill_byte: u8,
    /// Enclosing `xs:choice` `NodeId` for choice-dispatched frames, or `None` for straight-line frames.
    pub choice_term_id: Option<NodeId>,
    /// Compiled flat branch plans (`len == 1` for branchless frames).
    pub branches: Box<[DirectBranchPlan]>,
    /// 256-slot lookup table mapping byte 0 to a `branches` index, [`FRAME_BRANCH_FALLBACK`],
    /// or [`FRAME_BRANCH_INVALID`]. `None` for branchless straight-line frames.
    pub byte_lut: Option<Box<[u8; 256]>>,
    /// `true` when every valid dispatch key in `byte_lut` maps to a compiled entry in `branches`.
    pub all_branches_covered: bool,
    /// `true` when every compiled branch fits inside [`MAX_STACK_FRAME_BYTES`] (256 B).
    pub unparse_stack_eligible: bool,
}

impl DirectFramePlan {
    /// Compiles a flat [`DirectFramePlan`] from `schema` when one of the supported
    /// byte-aligned topologies matches strictly.
    ///
    /// Returns `None` cleanly whenever any invariant is not met, leaving execution on the
    /// general `ParserEngine` / `UnparserEngine` via `ArenaSink` / `InfosetArenaSource`.
    #[must_use]
    pub fn try_compile(schema: &SemanticSchema) -> Option<Self> {
        // Require both direct-arena capabilities so all general framing/hidden/escape rules already hold.
        if !schema.capabilities().supports_direct_arena_parse()
            || !schema.capabilities().supports_direct_arena_unparse()
        {
            return None;
        }
        let root_id = schema.root_element_id();
        let root_term = schema.semantic_term(root_id)?;
        let root_child_id = match &root_term.kind {
            SemanticTermKind::ComplexElement {
                child_id,
                is_nillable: false,
                occurrence,
                ..
            } if occurrence.is_scalar()
                && root_term.framing.alignment_bits <= 8
                && root_term.framing.bit_order == BitOrder::MostSignificantBitFirst
                && static_ascii_initiator(schema, root_term) == Some(&[]) =>
            {
                *child_id
            }
            _ => return None,
        };

        // Topology 3 check: root complex element with `Implicit` boundary wrapping a single
        // repeating complex frame element guarded by `testPattern="."`.
        let root_body_id = resolve_transparent_group_ref(schema, root_child_id)?;
        if matches!(
            root_term.framing.content_boundary,
            ContentBoundary::Implicit
        ) {
            if let Some(root_body) = schema.semantic_term(root_body_id) {
                if let SemanticTermKind::Sequence(seq) = &root_body.kind {
                    if seq.kind == SequenceKind::Ordered
                        && seq.separator.is_none()
                        && seq.members.len() == 1
                        && root_body.framing.alignment_bits <= 8
                        && root_body.framing.bit_order == BitOrder::MostSignificantBitFirst
                    {
                        let member_id = seq.members.first()?.member_id;
                        if let Some(frame_term) = schema.semantic_term(member_id) {
                            if let SemanticTermKind::ComplexElement {
                                is_nillable: false,
                                occurrence,
                                ..
                            } = &frame_term.kind
                            {
                                if occurrence.occurs_count_kind == OccursCountKind::Implicit
                                    && occurrence.max_occurs != Some(1)
                                    && has_dot_pattern_discriminator_only(schema, frame_term, true)
                                {
                                    let repeat = DirectFrameRepeat {
                                        min_occurs: occurrence.min_occurs,
                                        max_occurs: occurrence.max_occurs,
                                    };
                                    return compile_frame_body(
                                        schema,
                                        root_id,
                                        frame_term,
                                        Some(repeat),
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }

        // Topologies 1 & 2: single frame directly at `root_term`.
        compile_frame_body(schema, root_id, root_term, None)
    }

    /// Resolves a byte-0 dispatch value via `byte_lut` (for choice frames).
    #[inline]
    #[must_use]
    pub fn lookup_branch_slot(&self, tag_byte: u8) -> u8 {
        self.byte_lut
            .as_ref()
            .and_then(|lut| lut.get(usize::from(tag_byte)).copied())
            .unwrap_or(FRAME_BRANCH_INVALID)
    }

    /// Returns the total fixed wire byte length of a [`DirectBranchBody::Fixed`] branch
    /// (`initiator` + `payload_bytes`), or `None` for dynamic [`DirectBranchBody::Program`] branches.
    #[inline]
    #[must_use]
    pub fn branch_wire_bytes(&self, branch: &DirectBranchPlan) -> Option<usize> {
        let payload = branch.fixed_payload_bytes()?;
        let init = usize::from(branch.initiator.is_some());
        Some(init.saturating_add(payload))
    }
}

/// Resolves single- or multi-hop transparent `GroupRef` wrappers (cycle-safe, depth-bounded).
fn resolve_transparent_group_ref(schema: &SemanticSchema, mut id: NodeId) -> Option<NodeId> {
    for _ in 0..16 {
        let term = schema.semantic_term(id)?;
        match &term.kind {
            SemanticTermKind::GroupRef(gr) => {
                if !gr.is_transparent
                    || gr.chain_is_hidden
                    || term.framing.alignment_bits > 8
                    || term.framing.bit_order != BitOrder::MostSignificantBitFirst
                {
                    return None;
                }
                id = gr.ultimate_target;
            }
            _ => return Some(id),
        }
    }
    None
}

/// Compiles Topology 1 (branchless sequence) or Topology 2 (`lookAhead(0, 8)` choice) for `frame_term`.
fn compile_frame_body(
    schema: &SemanticSchema,
    root_term_id: NodeId,
    frame_term: &SemanticTerm,
    frame_repeat: Option<DirectFrameRepeat>,
) -> Option<DirectFramePlan> {
    let child_id = match &frame_term.kind {
        SemanticTermKind::ComplexElement {
            child_id,
            is_nillable: false,
            ..
        } if frame_term.framing.alignment_bits <= 8
            && frame_term.framing.bit_order == BitOrder::MostSignificantBitFirst
            && static_ascii_initiator(schema, frame_term) == Some(&[]) =>
        {
            *child_id
        }
        _ => return None,
    };

    let frame_bytes = match frame_term.framing.content_boundary {
        ContentBoundary::FixedBits(bits) if bits > 0 && bits.is_multiple_of(8) => {
            let bytes = bits / 8;
            if bytes > MAX_STACK_FRAME_BYTES {
                return None;
            }
            Some(bytes)
        }
        ContentBoundary::Implicit => None,
        _ => return None,
    };
    let fill_byte = frame_term.framing.fill_byte;
    let body_id = resolve_transparent_group_ref(schema, child_id)?;
    let body_term = schema.semantic_term(body_id)?;

    // Accept either `ComplexElement -> Sequence(1 member: Choice)` or `ComplexElement -> Choice`.
    let choice_term = match &body_term.kind {
        SemanticTermKind::Choice(_) => Some(body_term),
        SemanticTermKind::Sequence(seq) => {
            if seq.kind != SequenceKind::Ordered
                || !seq.separator.is_none()
                || body_term.framing.alignment_bits > 8
                || body_term.framing.bit_order != BitOrder::MostSignificantBitFirst
            {
                return None;
            }
            // Topology 1: straight-line byte-aligned `FixedBinarySequencePlan`, else `Program`.
            let branch_opt = seq
                .fixed_binary
                .as_ref()
                .and_then(|fb| compile_branch_from_fb(schema, frame_term.id, None, fb))
                .or_else(|| compile_branch_program(schema, frame_term.id, None, body_term));
            if let Some(branch) = branch_opt {
                let min_b = branch.min_payload_bytes();
                if let Some(max_b) = frame_bytes {
                    if min_b > max_b {
                        return None;
                    }
                }
                let unparse_stack_eligible = frame_bytes.unwrap_or(min_b) <= MAX_STACK_FRAME_BYTES;
                return Some(DirectFramePlan {
                    root_term_id,
                    frame_term_id: frame_term.id,
                    frame_repeat,
                    frame_bytes,
                    fill_byte,
                    choice_term_id: None,
                    branches: alloc::vec![branch].into_boxed_slice(),
                    byte_lut: None,
                    all_branches_covered: true,
                    unparse_stack_eligible,
                });
            }
            // Topology 2 wrapper: single-member sequence enclosing a `dfdlx:lookAhead(0, 8)` choice.
            if seq.members.len() != 1 {
                return None;
            }
            let inner_id = resolve_transparent_group_ref(schema, seq.members.first()?.member_id)?;
            let inner_term = schema.semantic_term(inner_id)?;
            matches!(inner_term.kind, SemanticTermKind::Choice(_)).then_some(inner_term)
        }
        _ => None,
    }?;

    // Topology 2: explicit fixed-size frame containing a `dfdlx:lookAhead(0, 8)` choice.
    let explicit_frame_bytes = frame_bytes?;
    let SemanticTermKind::Choice(cp) = &choice_term.kind else {
        return None;
    };
    if choice_term.framing.alignment_bits > 8
        || choice_term.framing.bit_order != BitOrder::MostSignificantBitFirst
        || !matches!(
            choice_term.framing.content_boundary,
            ContentBoundary::Implicit
        )
        || !choice_term.framing.initiator.is_none()
        || cp.default_empty_branch.is_some()
    {
        return None;
    }
    let ChoiceParseDispatch::Direct {
        lookahead: Some(la),
        ..
    } = &cp.parse_dispatch
    else {
        return None;
    };
    if la.offset_bits != 0 || la.bit_count != 8 || la.bit_order != BitOrder::MostSignificantBitFirst
    {
        return None;
    }
    let src_lut = la.byte_lut.as_ref()?;

    // Compile each eligible branch into a `Fixed` or structured `Program` `DirectBranchPlan`.
    let mut branches: Vec<DirectBranchPlan> = Vec::new();
    let mut compiled_map: Vec<(NodeId, u8)> = Vec::new();
    for bp in &cp.branches {
        if branches.len() >= usize::from(FRAME_BRANCH_FALLBACK) {
            break;
        }
        let Some(b_term) = schema.semantic_term(bp.branch_id) else {
            continue;
        };
        let SemanticTermKind::ComplexElement {
            child_id: b_child_id,
            is_nillable: false,
            occurrence,
            ..
        } = &b_term.kind
        else {
            continue;
        };
        if !occurrence.is_scalar()
            || b_term.framing.alignment_bits > 8
            || b_term.framing.bit_order != BitOrder::MostSignificantBitFirst
            || !matches!(b_term.framing.content_boundary, ContentBoundary::Implicit)
        {
            continue;
        }
        // Require unambiguous unparse branch routing back to `bp.branch_id`.
        if cp.select_unparse_branch(&b_term.name) != Some(ChoiceUnparseMatch::Unique(bp.branch_id))
        {
            continue;
        }
        let initiator = match static_ascii_initiator(schema, b_term) {
            Some([]) => None,
            Some(&[b]) => Some(b),
            _ => continue,
        };
        let Some(b_seq_id) = resolve_transparent_group_ref(schema, *b_child_id) else {
            continue;
        };
        let Some(b_seq_term) = schema.semantic_term(b_seq_id) else {
            continue;
        };
        let SemanticTermKind::Sequence(b_seq) = &b_seq_term.kind else {
            continue;
        };
        if b_seq.kind != SequenceKind::Ordered
            || !b_seq.separator.is_none()
            || b_seq_term.framing.alignment_bits > 8
            || b_seq_term.framing.bit_order != BitOrder::MostSignificantBitFirst
        {
            continue;
        }
        let branch = b_seq
            .fixed_binary
            .as_ref()
            .and_then(|fb| compile_branch_from_fb(schema, bp.branch_id, initiator, fb))
            .or_else(|| compile_branch_program(schema, bp.branch_id, initiator, b_seq_term));
        let Some(branch) = branch else {
            continue;
        };
        let min_wire_bytes =
            usize::from(initiator.is_some()).saturating_add(branch.min_payload_bytes());
        if min_wire_bytes > explicit_frame_bytes {
            continue;
        }
        let Ok(slot) = u8::try_from(branches.len()) else {
            break;
        };
        compiled_map.push((bp.branch_id, slot));
        branches.push(branch);
    }

    if branches.is_empty() {
        return None;
    }

    // Build compact 256-slot byte LUT distinguishing compiled, fallback, and invalid dispatch bytes.
    let mut byte_lut = Box::new([FRAME_BRANCH_INVALID; 256]);
    let mut all_branches_covered = true;
    for (idx, dst) in byte_lut.iter_mut().enumerate() {
        if let Some(target_id) = src_lut.get(idx).copied().flatten() {
            if let Some(&(_, slot)) = compiled_map.iter().find(|&&(id, _)| id == target_id) {
                *dst = slot;
            } else {
                *dst = FRAME_BRANCH_FALLBACK;
                all_branches_covered = false;
            }
        }
    }

    Some(DirectFramePlan {
        root_term_id,
        frame_term_id: frame_term.id,
        frame_repeat,
        frame_bytes: Some(explicit_frame_bytes),
        fill_byte,
        choice_term_id: Some(choice_term.id),
        branches: branches.into_boxed_slice(),
        byte_lut: Some(byte_lut),
        all_branches_covered,
        unparse_stack_eligible: explicit_frame_bytes <= MAX_STACK_FRAME_BYTES,
    })
}

/// Converts a byte-aligned MSB-first [`FixedBinarySequencePlan`] into a [`DirectBranchBody::Fixed`] plan.
fn compile_branch_from_fb(
    schema: &SemanticSchema,
    branch_term_id: NodeId,
    initiator: Option<u8>,
    fb: &FixedBinarySequencePlan,
) -> Option<DirectBranchPlan> {
    if !fb.all_byte_aligned
        || !fb.all_bcd_strict_compiled
        || fb.bit_order != BitOrder::MostSignificantBitFirst
        || fb.required_alignment_bits > 8
        || !fb.total_bits.is_multiple_of(8)
    {
        return None;
    }
    let payload_bytes = fb.total_bits / 8;
    if payload_bytes > usize::from(u16::MAX) {
        return None;
    }
    let mut fields = Vec::with_capacity(fb.steps.len());
    let mut offset: usize = 0;
    let mut max_repeat_count: u16 = 1;

    for step in &fb.steps {
        if step.bits_per_occ == 0 || !step.bits_per_occ.is_multiple_of(8) {
            return None;
        }
        let occ_bytes = step.bits_per_occ / 8;
        let byte_len = u16::try_from(occ_bytes).ok()?;
        let repeat_count = u16::try_from(step.repeat_count).ok()?;
        if repeat_count > max_repeat_count {
            max_repeat_count = repeat_count;
        }
        let payload_offset = u16::try_from(offset).ok()?;
        let kind = lower_field_kind(schema, &step.codec, occ_bytes)?;
        fields.push(AlignedFieldOp {
            term_id: step.term_id,
            kind,
            repeat_count,
            byte_len,
            payload_offset,
        });
        let step_total = occ_bytes.checked_mul(usize::from(repeat_count))?;
        offset = offset.checked_add(step_total)?;
    }

    if offset != payload_bytes {
        return None;
    }
    Some(DirectBranchPlan {
        branch_term_id,
        initiator,
        body: DirectBranchBody::Fixed {
            payload_bytes,
            total_occurrences: fb.total_occurrences,
            max_repeat_count,
            fields: fields.into_boxed_slice(),
        },
    })
}

/// Mutable compiler state threaded across nested sequences in [`compile_branch_program`].
struct ProgramCompileState {
    ops: Vec<FrameOp>,
    next_reg: u8,
    min_payload_bytes: usize,
    max_repeat_count: u16,
    max_extra_depth: u8,
}

/// Compiles a structured byte-aligned branch containing nested implicit containers,
/// `occursCount="{ ../<local> }"`, and/or `outputValueCalc="{ fn:count(../<local>) }"`.
fn compile_branch_program(
    schema: &SemanticSchema,
    branch_term_id: NodeId,
    initiator: Option<u8>,
    root_seq_term: &SemanticTerm,
) -> Option<DirectBranchPlan> {
    let mut state = ProgramCompileState {
        ops: Vec::new(),
        next_reg: 0,
        min_payload_bytes: 0,
        max_repeat_count: 1,
        max_extra_depth: 0,
    };
    compile_sequence_ops(schema, root_seq_term, 0, &mut state)?;
    if state.ops.is_empty() {
        return None;
    }
    Some(DirectBranchPlan {
        branch_term_id,
        initiator,
        body: DirectBranchBody::Program {
            min_payload_bytes: state.min_payload_bytes,
            max_repeat_count: state.max_repeat_count,
            extra_nesting_depth: state.max_extra_depth,
            ops: state.ops.into_boxed_slice(),
        },
    })
}

/// Flattens transparent non-hidden `GroupRef` and inline ordered `Sequence` wrappers
/// into the direct element siblings belonging to one logical complex container.
fn collect_logical_sequence_members<'s>(
    schema: &'s SemanticSchema,
    seq_term: &'s SemanticTerm,
    depth: u8,
    out: &mut Vec<&'s SemanticTerm>,
) -> Option<()> {
    if depth > 16 {
        return None;
    }
    let SemanticTermKind::Sequence(seq) = &seq_term.kind else {
        return None;
    };
    if seq.kind != SequenceKind::Ordered
        || !seq.separator.is_none()
        || seq_term.framing.alignment_bits > 8
        || seq_term.framing.bit_order != BitOrder::MostSignificantBitFirst
        || static_ascii_initiator(schema, seq_term) != Some(&[])
    {
        return None;
    }
    for mp in &seq.members {
        let target_id = resolve_transparent_group_ref(schema, mp.member_id)?;
        let member = schema.semantic_term(target_id)?;
        match &member.kind {
            SemanticTermKind::Sequence(_) => {
                collect_logical_sequence_members(schema, member, depth.saturating_add(1), out)?;
            }
            SemanticTermKind::SimpleElement { .. } | SemanticTermKind::ComplexElement { .. } => {
                out.push(member);
            }
            _ => return None,
        }
    }
    Some(())
}

/// Compiles one logical complex container's sequence into [`FrameOp`] instructions.
fn compile_sequence_ops(
    schema: &SemanticSchema,
    seq_term: &SemanticTerm,
    depth: usize,
    state: &mut ProgramCompileState,
) -> Option<()> {
    let mut members: Vec<&SemanticTerm> = Vec::new();
    collect_logical_sequence_members(schema, seq_term, 0, &mut members)?;

    // Check if any direct sibling uses unprefixed `../<local>` or `fn:count(../<local>)`.
    let uses_sibling_paths = members.iter().any(|m| {
        schema
            .term_expr_ast(m.id, ExprOrigin::OccursCount)
            .and_then(extract_parent_sibling_local)
            .is_some()
            || schema
                .term_expr_ast(m.id, ExprOrigin::OutputValueCalc)
                .and_then(extract_ovc_count_sibling_local)
                .is_some()
    });
    if uses_sibling_paths {
        for (i, m) in members.iter().enumerate() {
            if !unprefixed_sibling_path_ok(schema, m) {
                return None;
            }
            for other in members.iter().skip(i.saturating_add(1)) {
                if m.name.local_name == other.name.local_name {
                    return None;
                }
            }
        }
    }

    // Track already-emitted scalar elements in this container: `(term_id, local_name, op_idx, is_int)`.
    let mut emitted_scalars: Vec<(NodeId, &str, usize, bool)> = Vec::new();

    for member in &members {
        match &member.kind {
            SemanticTermKind::ComplexElement {
                child_id,
                is_nillable: false,
                occurrence,
                ..
            } => {
                if !occurrence.is_scalar()
                    || member.framing.alignment_bits > 8
                    || member.framing.bit_order != BitOrder::MostSignificantBitFirst
                    || !matches!(member.framing.content_boundary, ContentBoundary::Implicit)
                    || static_ascii_initiator(schema, member) != Some(&[])
                    || depth >= MAX_FRAME_CONTAINER_DEPTH
                {
                    return None;
                }
                let child_seq_id = resolve_transparent_group_ref(schema, *child_id)?;
                let child_seq_term = schema.semantic_term(child_seq_id)?;
                if !matches!(child_seq_term.kind, SemanticTermKind::Sequence(_)) {
                    return None;
                }
                let next_depth = depth.saturating_add(1);
                let next_depth_u8 = u8::try_from(next_depth).ok()?;
                if next_depth_u8 > state.max_extra_depth {
                    state.max_extra_depth = next_depth_u8;
                }
                state
                    .ops
                    .push(FrameOp::BeginContainer { term_id: member.id });
                compile_sequence_ops(schema, child_seq_term, next_depth, state)?;
                state.ops.push(FrameOp::EndContainer { term_id: member.id });
            }
            SemanticTermKind::SimpleElement {
                codec,
                occurrence,
                is_nillable: false,
                ..
            } => {
                if member.framing.alignment_bits > 8
                    || member.framing.bit_order != BitOrder::MostSignificantBitFirst
                    || static_ascii_initiator(schema, member) != Some(&[])
                    || schema
                        .term_expr_ast(member.id, ExprOrigin::InputValueCalc)
                        .is_some()
                {
                    return None;
                }
                let (kind, occ_bytes) = lower_simple_term_to_aligned(schema, member, codec)?;
                let byte_len = u16::try_from(occ_bytes).ok()?;

                let ovc_count_target = if let Some(ovc_ast) =
                    schema.term_expr_ast(member.id, ExprOrigin::OutputValueCalc)
                {
                    let ovc_local = extract_ovc_count_sibling_local(ovc_ast)?;
                    if !occurrence.is_scalar() || !is_aligned_int_kind(kind) {
                        return None;
                    }
                    // Sibling names were already proven unique in this container.
                    let target = members.iter().find(|m| m.name.local_name == ovc_local)?;
                    Some(target.id)
                } else {
                    None
                };

                match occurrence.occurs_count_kind {
                    OccursCountKind::Fixed | OccursCountKind::Implicit => {
                        let repeat_count = if occurrence.is_scalar() {
                            1u16
                        } else {
                            let max = occurrence.max_occurs?;
                            if occurrence.min_occurs != max || max == 0 {
                                return None;
                            }
                            u16::try_from(max).ok()?
                        };
                        if repeat_count > state.max_repeat_count {
                            state.max_repeat_count = repeat_count;
                        }
                        let op_idx = state.ops.len();
                        state.ops.push(FrameOp::ScalarField {
                            term_id: member.id,
                            kind,
                            repeat_count,
                            byte_len,
                            store_count_reg: None,
                            ovc_count_target,
                        });
                        let step_total = occ_bytes.checked_mul(usize::from(repeat_count))?;
                        state.min_payload_bytes =
                            state.min_payload_bytes.checked_add(step_total)?;
                        if repeat_count == 1 {
                            emitted_scalars.push((
                                member.id,
                                member.name.local_name.as_str(),
                                op_idx,
                                is_aligned_int_kind(kind),
                            ));
                        }
                    }
                    OccursCountKind::Expression if !occurrence.is_scalar() => {
                        if ovc_count_target.is_some() {
                            return None;
                        }
                        if let Some(c) = occurrence.occurs_count_constant {
                            if c == 0 {
                                return None;
                            }
                            let repeat_count = u16::try_from(c).ok()?;
                            if repeat_count > state.max_repeat_count {
                                state.max_repeat_count = repeat_count;
                            }
                            state.ops.push(FrameOp::ScalarField {
                                term_id: member.id,
                                kind,
                                repeat_count,
                                byte_len,
                                store_count_reg: None,
                                ovc_count_target: None,
                            });
                            let step_total = occ_bytes.checked_mul(usize::from(repeat_count))?;
                            state.min_payload_bytes =
                                state.min_payload_bytes.checked_add(step_total)?;
                        } else {
                            let count_local = schema
                                .term_expr_ast(member.id, ExprOrigin::OccursCount)
                                .and_then(extract_parent_sibling_local)?;
                            let &(_, _, prev_op_idx, is_int) = emitted_scalars
                                .iter()
                                .find(|&&(_, name, _, _)| name == count_local)?;
                            if !is_int {
                                return None;
                            }
                            let count_reg = match state.ops.get_mut(prev_op_idx)? {
                                FrameOp::ScalarField {
                                    store_count_reg, ..
                                } => {
                                    if let Some(existing) = *store_count_reg {
                                        existing
                                    } else {
                                        if usize::from(state.next_reg) >= MAX_FRAME_COUNT_REGS {
                                            return None;
                                        }
                                        let reg = state.next_reg;
                                        state.next_reg = state.next_reg.saturating_add(1);
                                        *store_count_reg = Some(reg);
                                        reg
                                    }
                                }
                                _ => return None,
                            };
                            let min_occurs = u16::try_from(occurrence.min_occurs).ok()?;
                            state.ops.push(FrameOp::DynRepeatField {
                                term_id: member.id,
                                kind,
                                byte_len,
                                count_reg,
                                min_occurs,
                            });
                        }
                    }
                    _ => return None,
                }
            }
            _ => return None,
        }
    }
    Some(())
}

/// Lowers a byte-aligned MSB-first [`PhysicalCodecPlan`] on a `SimpleElement` term to
/// `(AlignedFieldKind, occ_bytes)`.
fn lower_simple_term_to_aligned(
    schema: &SemanticSchema,
    term: &SemanticTerm,
    codec: &PhysicalCodecPlan,
) -> Option<(AlignedFieldKind, usize)> {
    match codec {
        PhysicalCodecPlan::BinaryStandardInt {
            simple_type,
            implicit_bits,
            explicit_bits,
            dynamic_length: false,
            byte_order: RuntimeValue::Static(bo),
            bit_order: BitOrder::MostSignificantBitFirst,
            ..
        } => {
            let bits = explicit_bits.unwrap_or(usize::from(*implicit_bits));
            if bits != usize::from(*implicit_bits) || !bits.is_multiple_of(8) {
                return None;
            }
            let occ_bytes = bits / 8;
            let le = *bo == ByteOrder::LittleEndian;
            let kind = aligned_int_kind(*simple_type, occ_bytes, le)?;
            Some((kind, occ_bytes))
        }
        PhysicalCodecPlan::BinaryFloat {
            is_double,
            float_rep: RuntimeValue::Static(BinaryFloatRep::Ieee),
            explicit_bits,
            dynamic_length: false,
            byte_order: RuntimeValue::Static(bo),
            bit_order: BitOrder::MostSignificantBitFirst,
        } => {
            let expected = if *is_double { 64usize } else { 32usize };
            if explicit_bits.unwrap_or(expected) != expected {
                return None;
            }
            let kind = match (*is_double, *bo) {
                (false, ByteOrder::BigEndian) => AlignedFieldKind::F32Be,
                (false, ByteOrder::LittleEndian) => AlignedFieldKind::F32Le,
                (true, ByteOrder::BigEndian) => AlignedFieldKind::F64Be,
                (true, ByteOrder::LittleEndian) => AlignedFieldKind::F64Le,
            };
            Some((kind, expected / 8))
        }
        PhysicalCodecPlan::BinaryBoolean {
            true_rep,
            false_rep,
            explicit_bits,
            dynamic_length: false,
            byte_order: RuntimeValue::Static(bo),
            bit_order: BitOrder::MostSignificantBitFirst,
        } => {
            let bits = explicit_bits.unwrap_or(32);
            if bits == 0 || bits > 32 || !bits.is_multiple_of(8) {
                return None;
            }
            let occ_bytes = bits / 8;
            let (true_rep, false_rep) = extract_bool_reps_sir(*true_rep, *false_rep);
            if let (Some(t), Some(f)) = (true_rep, false_rep) {
                if t == f {
                    return None;
                }
            }
            let kind = lower_bool_kind(occ_bytes, *bo, true_rep, false_rep)?;
            Some((kind, occ_bytes))
        }
        PhysicalCodecPlan::TextString {
            encoding: RuntimeValue::Static(EncodingKind::Ascii),
            fixed_bit_length: Some(bits),
            ..
        } => {
            if *bits == 0
                || !bits.is_multiple_of(8)
                || term.framing.truncate_specified_length_string
                || term.framing.text_trim_kind == TextTrimKind::Head
            {
                return None;
            }
            let occ_bytes = *bits / 8;
            let byte_len = u16::try_from(occ_bytes).ok()?;
            let tf = term.text_format(schema);
            let justification = tf.map_or(TextJustification::Left, |t| t.text_string_justification);
            let need_pad_byte = term.framing.text_trim_kind == TextTrimKind::PadChar
                || term.framing.text_pad_kind == TextPadKind::PadChar;
            let decoded_pad = if need_pad_byte {
                let raw = tf.map_or(" ", |t| t.text_pad_char.as_str());
                Some(decode_single_ascii_pad_byte(raw)?)
            } else {
                None
            };
            if term.framing.text_pad_kind == TextPadKind::PadChar
                && justification == TextJustification::None
            {
                return None;
            }
            let trim_pad_byte = if term.framing.text_trim_kind == TextTrimKind::PadChar {
                decoded_pad
            } else {
                None
            };
            let pad_byte = if term.framing.text_pad_kind == TextPadKind::PadChar {
                decoded_pad
            } else {
                None
            };
            Some((
                AlignedFieldKind::AsciiFixed {
                    byte_len,
                    replace_invalid: !term.framing.encoding_error_policy_error,
                    trim_pad_byte,
                    pad_byte,
                    justification,
                },
                occ_bytes,
            ))
        }
        PhysicalCodecPlan::BinaryCalendar {
            simple_type,
            rep: BinaryCalendarRep::Bcd,
        } => {
            let cal_id = term.framing.calendar_plan_id?;
            let cal = schema.calendar(cal_id)?;
            let is_expr_str = |s: &str| {
                let t = s.trim();
                t.starts_with('{') && t.ends_with('}') && !t.starts_with("{{")
            };
            if cal.bcd_layout.is_none()
                || !cal.pattern_kind_explicit
                || cal
                    .pattern_raw
                    .as_deref()
                    .is_none_or(|s| s.is_empty() || is_expr_str(s))
                || cal.time_zone_raw.as_deref().is_some_and(is_expr_str)
                || cal.language.as_deref().is_some_and(is_expr_str)
                || !matches!(term.framing.content_boundary, ContentBoundary::FixedBits(b) if b > 0 && b.is_multiple_of(8))
            {
                return None;
            }
            let ContentBoundary::FixedBits(bits) = term.framing.content_boundary else {
                return None;
            };
            let occ_bytes = bits / 8;
            if occ_bytes == 0 || occ_bytes > 8 {
                return None;
            }
            let kind = lower_bcd_calendar_kind(schema, *simple_type, occ_bytes, cal_id)?;
            Some((kind, occ_bytes))
        }
        _ => None,
    }
}

/// Maps a byte-aligned [`FixedBinaryScalarCodec`] to its flat [`AlignedFieldKind`].
fn lower_field_kind(
    schema: &SemanticSchema,
    codec: &FixedBinaryScalarCodec,
    occ_bytes: usize,
) -> Option<AlignedFieldKind> {
    match *codec {
        FixedBinaryScalarCodec::Int {
            simple_type,
            byte_order,
            ..
        } => aligned_int_kind(
            simple_type,
            occ_bytes,
            byte_order == ByteOrder::LittleEndian,
        ),
        FixedBinaryScalarCodec::Float32 { byte_order } if occ_bytes == 4 => {
            Some(match byte_order {
                ByteOrder::BigEndian => AlignedFieldKind::F32Be,
                ByteOrder::LittleEndian => AlignedFieldKind::F32Le,
            })
        }
        FixedBinaryScalarCodec::Float64 { byte_order } if occ_bytes == 8 => {
            Some(match byte_order {
                ByteOrder::BigEndian => AlignedFieldKind::F64Be,
                ByteOrder::LittleEndian => AlignedFieldKind::F64Le,
            })
        }
        FixedBinaryScalarCodec::Bool {
            byte_order,
            true_rep,
            false_rep,
            ..
        } => lower_bool_kind(occ_bytes, byte_order, true_rep, false_rep),
        FixedBinaryScalarCodec::FixedAsciiString {
            byte_len,
            replace_invalid,
            trim_pad_byte,
            pad_byte,
            justification,
        } => {
            let bl = u16::try_from(byte_len).ok()?;
            if usize::from(bl) != occ_bytes {
                return None;
            }
            Some(AlignedFieldKind::AsciiFixed {
                byte_len: bl,
                replace_invalid,
                trim_pad_byte,
                pad_byte,
                justification,
            })
        }
        FixedBinaryScalarCodec::BinaryBcdCalendar {
            simple_type,
            byte_len,
            calendar_id,
        } => {
            if usize::try_from(byte_len).ok()? != occ_bytes {
                return None;
            }
            lower_bcd_calendar_kind(schema, simple_type, occ_bytes, calendar_id)
        }
        _ => None,
    }
}

/// Maps a standard integer simple type, byte width, and endianness to [`AlignedFieldKind`].
#[inline]
const fn aligned_int_kind(
    simple_type: DfdlSimpleType,
    occ_bytes: usize,
    le: bool,
) -> Option<AlignedFieldKind> {
    match (simple_type, occ_bytes, le) {
        (DfdlSimpleType::UnsignedByte, 1, _) => Some(AlignedFieldKind::U8),
        (DfdlSimpleType::Byte, 1, _) => Some(AlignedFieldKind::I8),
        (DfdlSimpleType::UnsignedShort, 2, false) => Some(AlignedFieldKind::U16Be),
        (DfdlSimpleType::UnsignedShort, 2, true) => Some(AlignedFieldKind::U16Le),
        (DfdlSimpleType::Short, 2, false) => Some(AlignedFieldKind::I16Be),
        (DfdlSimpleType::Short, 2, true) => Some(AlignedFieldKind::I16Le),
        (DfdlSimpleType::UnsignedInt, 4, false) => Some(AlignedFieldKind::U32Be),
        (DfdlSimpleType::UnsignedInt, 4, true) => Some(AlignedFieldKind::U32Le),
        (DfdlSimpleType::Int, 4, false) => Some(AlignedFieldKind::I32Be),
        (DfdlSimpleType::Int, 4, true) => Some(AlignedFieldKind::I32Le),
        (DfdlSimpleType::UnsignedLong, 8, false) => Some(AlignedFieldKind::U64Be),
        (DfdlSimpleType::UnsignedLong, 8, true) => Some(AlignedFieldKind::U64Le),
        (DfdlSimpleType::Long, 8, false) => Some(AlignedFieldKind::I64Be),
        (DfdlSimpleType::Long, 8, true) => Some(AlignedFieldKind::I64Le),
        _ => None,
    }
}

/// Maps a byte-aligned binary boolean codec to [`AlignedFieldKind`].
fn lower_bool_kind(
    occ_bytes: usize,
    byte_order: ByteOrder,
    true_rep: Option<u64>,
    false_rep: Option<u64>,
) -> Option<AlignedFieldKind> {
    match occ_bytes {
        1 => {
            let t = match true_rep {
                Some(v) => Some(u8::try_from(v).ok()?),
                None => None,
            };
            let f = match false_rep {
                Some(v) => Some(u8::try_from(v).ok()?),
                None => None,
            };
            Some(AlignedFieldKind::Bool1 {
                true_rep: t,
                false_rep: f,
            })
        }
        2 | 4 => Some(AlignedFieldKind::BoolWide {
            byte_len: u8::try_from(occ_bytes).ok()?,
            little_endian: byte_order == ByteOrder::LittleEndian,
            true_rep,
            false_rep,
        }),
        _ => None,
    }
}

/// Maps a strict packed-BCD calendar descriptor to [`AlignedFieldKind`].
fn lower_bcd_calendar_kind(
    schema: &SemanticSchema,
    simple_type: DfdlSimpleType,
    occ_bytes: usize,
    calendar_id: CalendarPlanId,
) -> Option<AlignedFieldKind> {
    let bl = u8::try_from(occ_bytes).ok()?;
    let layout = schema.calendar(calendar_id).and_then(|c| c.bcd_layout)?;
    if simple_type == DfdlSimpleType::Time && bl == 3 && layout.slot_count == 3 {
        let slots = layout.active_slots();
        if let [s0, s1, s2] = slots {
            if matches!(s0.kind, BcdFieldKind::Hour12 | BcdFieldKind::Hour24)
                && s0.nibble_offset == 0
                && s0.nibble_len == 2
                && s1.kind == BcdFieldKind::Minute
                && s1.nibble_offset == 2
                && s1.nibble_len == 2
                && s2.kind == BcdFieldKind::Second
                && s2.nibble_offset == 4
                && s2.nibble_len == 2
            {
                return Some(AlignedFieldKind::BcdTimeHms3 {
                    is_12h: s0.kind == BcdFieldKind::Hour12,
                });
            }
        }
    }
    Some(AlignedFieldKind::BcdCalendar {
        simple_type,
        byte_len: bl,
        calendar_id,
    })
}
