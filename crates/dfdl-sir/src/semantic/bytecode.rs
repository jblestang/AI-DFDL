//! Unified linear bytecode IR (`LinearBytecodePlan`) compiled once from `SemanticSchema`.
//!
//! Flattens complex elements, ordered sequences (fusing `FixedBinarySequencePlan`),
//! transparent `GroupRef` wrappers, direct-dispatch `xs:choice` groups, and fixed/expression
//! /`testPattern="."` array loops into flat, iterative `ParseOp` and `UnparseOp` instruction
//! tapes executed against `InfosetArena`.
//!
//! For mixed schemas whose root element is eligible and free of schema-wide hazards
//! (no hidden groups, no `contentLength`/`valueLength` expressions, no runtime variables,
//! no cross-subtree unparse suspensions), ineligible child subtrees emit
//! `CallGeneral { term_id }` so static binary/choice framing stays on the linear bytecode VM
//! while delimited or dynamic subtrees delegate transparently to the general engine.

extern crate alloc;
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::common::NumberBodyKind;
use crate::types::{
    AlignmentKind, LengthKind, LengthUnits, NodeId, OccursCountKind, ParseUnparsePolicy,
    SeparatorPosition, SeparatorSuppressionPolicy, SequenceKind, TextNumberRep, TextPadKind,
    TextTrimKind,
};
use dfdl_core::encoding::EncodingKind;
use dfdl_core::io::traits::BitOrder;
use dfdl_infoset::DfdlSimpleType;
use dfdl_types::limits::MAX_COMPILE_GRAPH_DEPTH;
use dfdl_types::types::QName;

use super::analysis::EffectFlags;
use super::choice::ChoiceParseDispatch;
use super::codec::PhysicalCodecPlan;
use super::expr_plan::{BoundExprOp, ExprId, RuntimeValue};
use super::framing::{ContentBoundary, DelimiterKind, StaticDelimId};
use super::lowering::{SemanticSchema, SemanticTerm, SemanticTermKind};
use super::sequence::OccurrencePlan;

/// Maximum complex-element nesting depth executed directly by the linear bytecode VMs.
///
/// Bounding stack frames to 8 keeps both VM frame arrays compact (~256 bytes) so steady-state
/// parsing and unparsing avoid clearing kilobytes of stack memory per message. Deeper schemas
/// fall back cleanly to the recursive direct-arena runner.
pub const MAX_BYTECODE_VM_FRAMES: usize = 8;

/// Maximum nested array loop depth executed directly by the linear bytecode VMs.
///
/// Bounding loop frames to 4 keeps both VM loop arrays tiny (~80 bytes) while covering all
/// common nested-array binary formats. Deeper schemas fall back cleanly to recursive execution.
pub const MAX_BYTECODE_VM_LOOPS: usize = 4;

/// Maximum nested speculative Point-of-Uncertainty depth tracked by the parse bytecode VM.
pub const MAX_BYTECODE_VM_POUS: usize = 4;

/// Scalar codec descriptors supported by delimited bytecode instructions (e.g., CSV fields).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BytecodeDelimScalarKind {
    /// Unescaped delimited `xs:string` with no trimming/padding.
    String {
        /// Static single-byte-compatible encoding (`Ascii` or `Utf8`).
        encoding: EncodingKind,
        /// `true` when `dfdl:encodingErrorPolicy="replace"`, `false` for `"error"`.
        replace_invalid: bool,
    },
    /// Base-10 standard text integer (`xs:byte`..`xs:unsignedLong`).
    TextInt {
        /// Target XSD integer simple type.
        simple_type: DfdlSimpleType,
        /// Static single-byte-compatible encoding (`Ascii` or `Utf8`).
        encoding: EncodingKind,
        /// `true` when `dfdl:textNumberCheckPolicy="lax"`, `false` for `"strict"`.
        lax: bool,
        /// Uniform integer grouping interval (`0` when ungrouped).
        grouping_size: u8,
        /// Single-byte ASCII grouping separator (`0` when ungrouped).
        grouping_sep: u8,
    },
}

/// Output line-ending emitted by [`UnparseOp::WriteNl`] for `%NL;` terminators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BytecodeNewLine {
    /// Line feed (`\n`).
    Lf,
    /// Carriage return + line feed (`\r\n`).
    CrLf,
    /// Carriage return (`\r`).
    Cr,
}

/// Sequence terminator shape supported by delimited bytecode sequences.
#[derive(Clone, Copy)]
enum DelimStop {
    /// Single static 7-bit ASCII byte.
    Byte(u8),
    /// `%NL;` line ending (`\r\n`, `\n`, or `\r`).
    Nl,
}

/// Parse-time linear bytecode instruction executed iteratively against `InfosetArena`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseOp {
    /// Applies framing/initiator, pushes a complex `InfosetArena` element, and enters its scope.
    EnterComplex {
        /// Schema term `NodeId` of the complex element (used when `initiator` is `Some`).
        term_id: NodeId,
        /// Index into [`LinearBytecodePlan::qnames`].
        qname_idx: u16,
        /// Bit alignment boundary (`>= 1`).
        align_bits: u16,
        /// Leading skip width in bits.
        leading_skip_bits: u32,
        /// Optional static ASCII initiator delimiter handle.
        initiator: Option<StaticDelimId>,
        /// Effective bit order for the complex element.
        bit_order: BitOrder,
        /// Optional explicit content width in bits (`ContentBoundary::FixedBits`).
        expected_bits: Option<u32>,
    },
    /// Closes the active complex `InfosetArena` element and skips trailing bits.
    ExitComplex {
        /// Index into [`LinearBytecodePlan::qnames`] for the complex element being closed.
        qname_idx: u16,
        /// Trailing skip width in bits.
        trailing_skip_bits: u32,
    },
    /// Applies non-element alignment, skip, and bit-order framing.
    ApplyFraming {
        /// Bit alignment boundary (`>= 1`).
        align_bits: u16,
        /// Skip width in bits.
        skip_bits: u32,
        /// Effective bit order.
        bit_order: BitOrder,
    },
    /// Consumes a static initiator delimiter.
    ConsumeInitiator {
        /// Owning term `NodeId`.
        term_id: NodeId,
        /// Interned static delimiter handle.
        delim_id: StaticDelimId,
    },
    /// Executes a precompiled `FixedBinarySequencePlan` fused directly into `InfosetArena`.
    RunFixedBinarySeq {
        /// Schema term `NodeId` owning the `FixedBinarySequencePlan`.
        seq_term_id: NodeId,
        /// Index into [`LinearBytecodePlan::fixed_seq_name_ids`].
        name_table_idx: u16,
    },
    /// Parses one direct-arena-eligible simple element occurrence.
    ParseSimpleElement {
        /// Schema term `NodeId` of the simple element.
        term_id: NodeId,
        /// Index into [`LinearBytecodePlan::qnames`].
        qname_idx: u16,
    },
    /// Dispatches a `dfdlx:lookAhead`-keyed `xs:choice` using `lookahead_tables[table_idx]`.
    ChoiceLookAhead {
        /// Schema term `NodeId` of the `xs:choice`.
        choice_term_id: NodeId,
        /// Index into [`LinearBytecodePlan::lookahead_tables`].
        table_idx: u16,
    },
    /// Begins a fixed-count array loop (`0..count`). If `count == 0`, jumps to `end_pc`.
    LoopFixedBegin {
        /// Exact iteration count.
        count: u32,
        /// PC immediately following the matching `LoopEnd`.
        end_pc: u32,
    },
    /// Begins an `occursCountKind="expression"` array loop bounded by `term_id`.
    LoopExprBegin {
        /// Element term `NodeId` whose `occursCount` expression is evaluated.
        term_id: NodeId,
        /// PC immediately following the matching `LoopEnd`.
        end_pc: u32,
    },
    /// Begins a `testPattern="."` repeating complex element loop.
    LoopDotPatternBegin {
        /// Element term `NodeId`.
        term_id: NodeId,
        /// Lower bound `minOccurs`.
        min_occurs: u32,
        /// Optional upper bound `maxOccurs`.
        max_occurs: Option<u32>,
        /// PC immediately following the matching `LoopEnd`.
        end_pc: u32,
    },
    /// Ends the innermost loop and jumps back to `begin_pc` while occurrences remain.
    LoopEnd {
        /// PC of the matching `Loop*Begin` instruction.
        begin_pc: u32,
    },
    /// Parses one delimited scalar field directly into `InfosetArena`.
    ParseDelimitedScalar {
        /// Schema term `NodeId` of the simple element.
        term_id: NodeId,
        /// Index into [`LinearBytecodePlan::qnames`].
        qname_idx: u16,
        /// Pre-classified scalar decoder kind.
        kind: BytecodeDelimScalarKind,
        /// Single-byte ASCII stop delimiter when `has_stop_byte` is `true`.
        stop_byte: u8,
        /// Whether `stop_byte` terminates this field.
        has_stop_byte: bool,
        /// Whether `\r`/`\n` terminates this field.
        stop_on_nl: bool,
        /// Whether EOF may cleanly terminate this field (no required trailing delimiter).
        allow_eof: bool,
    },
    /// Consumes a single static ASCII byte (separator or terminator).
    ConsumeByte {
        /// Expected byte value.
        byte: u8,
    },
    /// Consumes a `%NL;` line terminator (`\r\n`, `\n`, or `\r`).
    ConsumeNl {
        /// Whether EOF may satisfy a missing final terminator.
        can_be_missing: bool,
    },
    /// Evaluates a `dfdl:inputValueCalc` expression directly on `InfosetArena`.
    EvalInputValueCalc {
        /// Schema term `NodeId`.
        term_id: NodeId,
        /// Index into [`LinearBytecodePlan::qnames`].
        qname_idx: u16,
        /// Compiled expression inventory index.
        expr_id: ExprId,
        /// Target XSD simple type for result coercion.
        simple_type: DfdlSimpleType,
    },
    /// Parses a dynamic explicit-byte-length `xs:string` directly into `InfosetArena`.
    ParseDynLenString {
        /// Schema term `NodeId`.
        term_id: NodeId,
        /// Index into [`LinearBytecodePlan::qnames`].
        qname_idx: u16,
        /// Compiled length expression index.
        length_expr_id: ExprId,
        /// Static single-byte-compatible encoding (`Ascii` or `Utf8`).
        encoding: EncodingKind,
        /// `true` when `dfdl:encodingErrorPolicy="replace"`, `false` for `"error"`.
        replace_invalid: bool,
    },
    /// Pushes a speculative Point-of-Uncertainty checkpoint jumping to `fail_pc` on recoverable error.
    PushPoU {
        /// Instruction PC of the next alternative branch (or `FailChoice`).
        fail_pc: u32,
    },
    /// Evaluates an expression discriminator against the active PoU; marks it resolved on truthy EBV.
    EvalDiscriminator {
        /// Compiled discriminator expression index.
        expr_id: ExprId,
    },
    /// Pops and commits the innermost Point-of-Uncertainty checkpoint.
    PopPoU,
    /// Raises a `Parse` error indicating every branch of a speculative `xs:choice` failed.
    FailChoice {
        /// Owning `xs:choice` `NodeId`.
        choice_term_id: NodeId,
    },
    /// Unconditional jump to `pc`.
    Jump(u32),
    /// Hybrid escape delegating a self-contained ineligible subtree to `ParserEngine`.
    CallGeneral {
        /// Subtree root `NodeId`.
        term_id: NodeId,
    },
    /// Terminates bytecode execution cleanly.
    Halt,
}

/// Unparse-time linear bytecode instruction executed iteratively against `InfosetArena`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnparseOp {
    /// Consumes the matching complex `ArenaNode`, applies framing/initiator, and enters its children.
    EnterComplex {
        /// Schema term `NodeId` (used when `initiator` is `Some`).
        term_id: NodeId,
        /// Index into [`LinearBytecodePlan::qnames`].
        qname_idx: u16,
        /// Bit alignment boundary (`>= 1`).
        align_bits: u16,
        /// Leading skip width in bits.
        leading_skip_bits: u32,
        /// Fill byte for alignment/skip padding.
        fill_byte: u8,
        /// Optional static ASCII initiator handle.
        initiator: Option<StaticDelimId>,
        /// Effective bit order.
        bit_order: BitOrder,
        /// Optional explicit content width in bits (`ContentBoundary::FixedBits`).
        expected_bits: Option<u32>,
    },
    /// Pops the active complex `ArenaNode` cursor and emits trailing skip bits.
    ExitComplex {
        /// Index into [`LinearBytecodePlan::qnames`] for the complex element being closed.
        qname_idx: u16,
        /// Trailing skip width in bits.
        trailing_skip_bits: u32,
        /// Fill byte for trailing skip padding.
        fill_byte: u8,
    },
    /// Applies non-element alignment, skip, and bit-order framing.
    ApplyFraming {
        /// Bit alignment boundary (`>= 1`).
        align_bits: u16,
        /// Skip width in bits.
        skip_bits: u32,
        /// Fill byte for alignment/skip padding.
        fill_byte: u8,
        /// Effective bit order.
        bit_order: BitOrder,
    },
    /// Writes a static initiator delimiter.
    WriteInitiator {
        /// Owning term `NodeId`.
        term_id: NodeId,
        /// Interned static delimiter handle.
        delim_id: StaticDelimId,
    },
    /// Executes a precompiled `FixedBinarySequencePlan` directly from `InfosetArena`.
    RunFixedBinarySeq {
        /// Schema term `NodeId` owning the `FixedBinarySequencePlan`.
        seq_term_id: NodeId,
        /// Index into [`LinearBytecodePlan::fixed_seq_name_ids`].
        name_table_idx: u16,
    },
    /// Unparses one direct-arena-eligible simple element occurrence.
    UnparseSimpleElement {
        /// Schema term `NodeId`.
        term_id: NodeId,
        /// Index into [`LinearBytecodePlan::qnames`].
        qname_idx: u16,
    },
    /// Selects a choice branch for unparsing via `unparse_choice_tables[table_idx]`.
    ChoiceSelect {
        /// Schema term `NodeId` of the `xs:choice`.
        choice_term_id: NodeId,
        /// Index into [`LinearBytecodePlan::unparse_choice_tables`].
        table_idx: u16,
    },
    /// Begins a fixed-count unparse loop over `count` occurrences.
    LoopFixedBegin {
        /// Exact occurrence count to emit.
        count: u32,
        /// Declared `minOccurs`.
        min_occurs: u32,
        /// Declared `maxOccurs`.
        max_occurs: Option<u32>,
        /// Owning element term `NodeId`.
        term_id: NodeId,
        /// PC immediately following the matching `LoopEnd`.
        end_pc: u32,
    },
    /// Begins a dynamic-count unparse loop iterating matching children in the active arena frame.
    LoopArenaCountBegin {
        /// Owning element term `NodeId`.
        term_id: NodeId,
        /// Index into [`LinearBytecodePlan::qnames`].
        qname_idx: u16,
        /// Declared `minOccurs`.
        min_occurs: u32,
        /// Declared `maxOccurs`.
        max_occurs: Option<u32>,
        /// `true` for non-scalar `occursCountKind="expression"` arrays (GFD.240 §16.1.4).
        is_expr_array: bool,
        /// PC immediately following the matching `LoopEnd`.
        end_pc: u32,
    },
    /// Ends the innermost loop and jumps back to `begin_pc` while occurrences remain.
    LoopEnd {
        /// PC of the matching `Loop*Begin` instruction.
        begin_pc: u32,
    },
    /// Unparses one delimited scalar field directly from `InfosetArena`.
    UnparseDelimitedScalar {
        /// Schema term `NodeId`.
        term_id: NodeId,
        /// Index into [`LinearBytecodePlan::qnames`].
        qname_idx: u16,
        /// Pre-classified scalar encoder kind.
        kind: BytecodeDelimScalarKind,
    },
    /// Writes a single static ASCII byte (separator or terminator).
    WriteByte {
        /// Byte value to write.
        byte: u8,
    },
    /// Writes a `%NL;` line ending according to `dfdl:outputNewLine`.
    WriteNl {
        /// Pre-resolved line ending sequence.
        output_nl: BytecodeNewLine,
    },
    /// Consumes an optional `dfdl:inputValueCalc` node without emitting wire bits (GFD.240 §17.1).
    SkipInputValueCalc {
        /// Index into [`LinearBytecodePlan::qnames`].
        qname_idx: u16,
    },
    /// Unparses a dynamic explicit-byte-length `xs:string` directly from `InfosetArena`.
    UnparseDynLenString {
        /// Schema term `NodeId`.
        term_id: NodeId,
        /// Index into [`LinearBytecodePlan::qnames`].
        qname_idx: u16,
        /// Compiled length expression index.
        length_expr_id: ExprId,
        /// Static single-byte-compatible encoding (`Ascii` or `Utf8`).
        encoding: EncodingKind,
        /// `true` when `dfdl:encodingErrorPolicy="replace"`, `false` for `"error"`.
        replace_invalid: bool,
        /// Fill byte emitted when the string is shorter than the evaluated byte length.
        fill_byte: u8,
    },
    /// Unconditional jump to `pc`.
    Jump(u32),
    /// Hybrid escape delegating a self-contained ineligible subtree to `UnparserEngine`.
    CallGeneral {
        /// Subtree root `NodeId`.
        term_id: NodeId,
    },
    /// Terminates bytecode execution cleanly.
    Halt,
}

/// Maps a `ChoicePlan` branch `NodeId` to its compiled bytecode entry PC for parsing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BytecodeLookAheadEntry {
    /// Target branch `NodeId` produced by `CompiledLookAheadDispatch::resolve_key`.
    pub branch_id: NodeId,
    /// Target bytecode PC to jump to when `branch_id` matches.
    pub target_pc: u32,
}

/// Self-contained `dfdlx:lookAhead` dispatch metadata carried on [`BytecodeLookAheadTable`].
///
/// Allows `dfdl-parser` bytecode VM and `dfdl-jit` CFG lowering to dispatch choice lookahead
/// without consulting `schema.semantic_term(choice_term_id)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BytecodeLookAheadSpec {
    /// Compiled `dfdlx:lookAhead` dispatch descriptor (offset, width, bit order, LUT).
    pub lookahead: super::choice::CompiledLookAheadDispatch,
    /// `choiceBranchKeyRanges` lowered verbatim alongside `lookahead` for `lookup_u64`.
    pub key_ranges: Box<[super::choice::ChoiceKeyRange]>,
}

/// Precomputed loop-count metadata for `ParseOp::LoopExprBegin` / `UnparseOp::LoopArenaCountBegin`.
///
/// Eliminates repeated `semantic_term` / `expr_plan` walks in `dfdl-jit` and bytecode VMs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BytecodeLoopExprSpec {
    /// Owning repeated element `NodeId`.
    pub term_id: NodeId,
    /// Declared `minOccurs`.
    pub min_occurs: usize,
    /// Declared `maxOccurs` (`None` = unbounded).
    pub max_occurs: Option<usize>,
    /// Declared `dfdl:occursCountKind`.
    pub occurs_count_kind: crate::types::OccursCountKind,
    /// Pre-resolved `../<sibling>` QName index for `LoopExprBegin`, when eligible.
    pub sibling_count_qname_idx: Option<u32>,
    /// Pre-resolved `fn:count(../<sibling>)` QName index for `outputValueCalc`, when eligible.
    pub ovc_count_sibling_qname_idx: Option<u32>,
}

/// Dispatch table binding a `dfdlx:lookAhead` choice term to branch bytecode PCs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BytecodeLookAheadTable {
    /// Owning `xs:choice` `NodeId`.
    pub choice_term_id: NodeId,
    /// Mapping from branch `NodeId` to bytecode entry PC.
    pub entries: Box<[BytecodeLookAheadEntry]>,
    /// Self-contained lookahead spec (present for every compiled `ChoiceLookAhead` table).
    pub spec: Option<BytecodeLookAheadSpec>,
}

/// Maps a `ChoicePlan` branch `NodeId` to its compiled bytecode entry PC for unparsing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BytecodeUnparseChoiceEntry {
    /// Target branch `NodeId` produced by `ChoicePlan::select_unparse_branch`.
    pub branch_id: NodeId,
    /// Target bytecode PC to jump to when `branch_id` is selected.
    pub target_pc: u32,
    /// Pre-interned [`LinearBytecodePlan::qnames`] index when every branch in the owning
    /// choice is a distinct simple/complex element (enables zero-lookup `u32 == u32` dispatch).
    pub first_qname_idx: Option<u16>,
}

/// Dispatch table binding an unparsed `xs:choice` term to branch bytecode PCs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BytecodeUnparseChoiceTable {
    /// Owning `xs:choice` `NodeId`.
    pub choice_term_id: NodeId,
    /// Mapping from branch `NodeId` to bytecode entry PC.
    pub entries: Box<[BytecodeUnparseChoiceEntry]>,
}

/// Power-of-two 16-byte pre-specialized byte-aligned step fusing `name_id` and `step_bytes`.
///
/// Replaces the 10-byte `AlignedFixedOp` + separate `name_ids[i]` slice lookup inside hot
/// fixed-binary parse/unparse loops so each step loads in one `lsl #4` address calculation
/// with zero `madd #10` or `umull` instructions.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FusedAlignedOp {
    /// Pre-interned [`LinearBytecodePlan::qnames`] index for this step.
    pub name_id: u32,
    /// Precomputed total wire bytes for this step (`byte_len * repeat_count`).
    pub step_bytes: u32,
    /// Wire byte length per occurrence (`>= 1`).
    pub byte_len: u16,
    /// Exact occurrence repeat count (`>= 1`).
    pub repeat_count: u16,
    /// Pre-specialized scalar decode/encode operation tag.
    pub op: super::sequence::AlignedScalarOp,
}

// Compile-time layout assertion ensuring 16-byte power-of-two stride (`8` ops per 128 B cache line).
const _: () = assert!(core::mem::size_of::<FusedAlignedOp>() == 16);

/// Fast-path descriptor for single-root fixed-binary schemas eligible to bypass the VM loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectFixedRootPlan {
    /// Root complex element term `NodeId`.
    pub root_term_id: NodeId,
    /// Pre-interned [`LinearBytecodePlan::qnames`] index of the root element.
    pub root_qname_idx: u16,
    /// Fused fixed-binary sequence term `NodeId` directly under the root element.
    pub seq_term_id: NodeId,
    /// Index into [`LinearBytecodePlan::fixed_seq_name_ids`] and [`LinearBytecodePlan::fixed_seq_fused_ops`].
    pub name_table_idx: u16,
    /// Root entry alignment in bits (`>= 1`).
    pub align_bits: u16,
    /// Effective root bitstream bit order.
    pub bit_order: BitOrder,
}

/// Compiled linear bytecode program for one [`SemanticSchema`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinearBytecodePlan {
    /// Flat parse instruction tape (terminates with [`ParseOp::Halt`]).
    pub parse_ops: Box<[ParseOp]>,
    /// Flat unparse instruction tape (terminates with [`UnparseOp::Halt`]).
    pub unparse_ops: Box<[UnparseOp]>,
    /// Reference-counted interned `QName` pool bound once per `InfosetArena` for zero-atomic reuse.
    pub qnames: Arc<[QName]>,
    /// Per-`RunFixedBinarySeq` pre-interned [`Self::qnames`] indices aligned to `fb.steps`.
    pub fixed_seq_name_ids: Box<[Box<[u32]>]>,
    /// Per-`RunFixedBinarySeq` 16-byte fused aligned ops (`empty` when `fb.aligned_ops` is empty).
    pub fixed_seq_fused_ops: Box<[Box<[FusedAlignedOp]>]>,
    /// Parse-time `xs:choice` branch PC jump tables.
    pub lookahead_tables: Box<[BytecodeLookAheadTable]>,
    /// Unparse-time `xs:choice` branch PC jump tables.
    pub unparse_choice_tables: Box<[BytecodeUnparseChoiceTable]>,
    /// Self-contained loop-count specs indexed by `term_id` (sorted by `term_id`).
    pub loop_expr_specs: Box<[BytecodeLoopExprSpec]>,
    /// Sorted `(term_id, slab_bytes, wire_bytes)` estimates for simple elements referenced
    /// by this bytecode plan (eliminates `semantic_term` lookups in `dfdl-jit`).
    pub simple_byte_sizes: Box<[(NodeId, u32, u32)]>,
    /// Direct VM-bypass plan when the entire schema is `[EnterComplex, RunFixedBinarySeq, ExitComplex, Halt]`.
    pub direct_fixed_root: Option<DirectFixedRootPlan>,
    /// Conservative upper bound on simultaneous `EnterComplex` frame depth during parsing.
    pub max_parse_frame_depth: u8,
    /// Conservative upper bound on simultaneous loop frame depth during parsing.
    pub max_parse_loop_depth: u8,
    /// Conservative upper bound on simultaneous `EnterComplex` frame depth during unparsing.
    pub max_unparse_frame_depth: u8,
    /// Conservative upper bound on simultaneous loop frame depth during unparsing.
    pub max_unparse_loop_depth: u8,
    /// `true` when at least one `CallGeneral` escape instruction was emitted.
    pub has_general_calls: bool,
    /// `true` when [`Self::parse_ops`] contains at least one [`ParseOp::PushPoU`] instruction.
    ///
    /// Allows the parser VM to execute a tight PoU-free fast loop without stack-allocating
    /// rollback frames or wrapping every opcode in a closure.
    pub has_pous: bool,
    /// `true` when [`Self::parse_ops`] is valid and ready to execute.
    pub parse_eligible: bool,
    /// `true` when [`Self::unparse_ops`] is valid and ready to execute.
    pub unparse_eligible: bool,
}

/// Scratch builder collecting interned QNames, jump tables, and instruction tapes.
struct BytecodeCompiler<'a> {
    /// Lowered schema being compiled.
    schema: &'a SemanticSchema,
    /// Emitted parse instructions.
    parse_ops: Vec<ParseOp>,
    /// Emitted unparse instructions.
    unparse_ops: Vec<UnparseOp>,
    /// Deduplicated QName pool.
    qnames: Vec<QName>,
    /// Pre-interned step name ID tables for each fused `FixedBinarySequencePlan`.
    fixed_seq_name_ids: Vec<Box<[u32]>>,
    /// Deduplication map from `seq_term_id` to `fixed_seq_name_ids` slot.
    fixed_seq_name_map: Vec<(NodeId, u16)>,
    /// Parse-time choice tables.
    lookahead_tables: Vec<BytecodeLookAheadTable>,
    /// Unparse-time choice tables.
    unparse_choice_tables: Vec<BytecodeUnparseChoiceTable>,
    /// Tracks whether any `CallGeneral` escape was emitted.
    has_general_calls: bool,
    /// Tracks whether at least one direct non-`CallGeneral` member was compiled.
    has_direct_member: bool,
    /// Enables emitting `CallGeneral` for ineligible children of the root sequence.
    allow_hybrid: bool,
    /// Active DFS stack for cycle detection.
    visiting: Vec<NodeId>,
    /// Current complex-element nesting depth against [`MAX_BYTECODE_VM_FRAMES`].
    frame_depth: usize,
    /// Current loop nesting depth against [`MAX_BYTECODE_VM_LOOPS`].
    loop_depth: usize,
    /// Current speculative Point-of-Uncertainty nesting depth against [`MAX_BYTECODE_VM_POUS`].
    pou_depth: usize,
    /// `true` when the enclosing schema already passed `direct_arena_parse` (or unparse) checks.
    assume_direct_eligible: bool,
}

/// Effect flags that disqualify a subtree from isolated hybrid `CallGeneral` execution.
///
/// Subtrees carrying calculated values (`inputValueCalc`/`outputValueCalc`), dynamic property
/// expressions, assertions/discriminators, or variable statements can inspect parent/sibling
/// infoset nodes that are unavailable when `CallGeneral` executes on a fresh `InfosetBuilder`.
const HYBRID_CALL_GENERAL_FORBIDDEN_EFFECTS: EffectFlags = EffectFlags::HAS_INPUT_VALUE_CALC
    .union(EffectFlags::HAS_OUTPUT_VALUE_CALC)
    .union(EffectFlags::HAS_DYNAMIC_EXPRESSION)
    .union(EffectFlags::HAS_ASSERTS_OR_DISCRIMINATORS)
    .union(EffectFlags::HAS_NEW_VARIABLE_INSTANCE)
    .union(EffectFlags::HAS_SET_VARIABLE);

impl<'a> BytecodeCompiler<'a> {
    /// Interns `qname` in `self.qnames` and returns its compact `u16` index.
    fn intern_qname(&mut self, qname: &QName) -> Option<u16> {
        if let Some(idx) = self.qnames.iter().position(|q| q == qname) {
            return u16::try_from(idx).ok();
        }
        let idx = u16::try_from(self.qnames.len()).ok()?;
        self.qnames.push(qname.clone());
        Some(idx)
    }

    /// Interns every `FixedBinaryFieldStep::name` once and returns its shared `fixed_seq_name_ids` slot.
    fn intern_fixed_seq_names(
        &mut self,
        seq_term_id: NodeId,
        fb: &super::sequence::FixedBinarySequencePlan,
    ) -> Option<u16> {
        if let Some((_, idx)) = self
            .fixed_seq_name_map
            .iter()
            .find(|(id, _)| *id == seq_term_id)
        {
            return Some(*idx);
        }
        let mut ids = Vec::with_capacity(fb.steps.len());
        for step in &fb.steps {
            let qid = self.intern_qname(&step.name)?;
            ids.push(u32::from(qid));
        }
        let tbl_idx = u16::try_from(self.fixed_seq_name_ids.len()).ok()?;
        self.fixed_seq_name_ids.push(ids.into_boxed_slice());
        self.fixed_seq_name_map.push((seq_term_id, tbl_idx));
        Some(tbl_idx)
    }

    /// Returns `true` when `expr_id` resolves to a non-variable `BoundExprOp` executable on `InfosetArena`.
    fn expr_is_arena_vm_ready(&self, expr_id: ExprId, allow_self_eq: bool) -> bool {
        let Some(entry) = self.schema.expr_entry(expr_id) else {
            return false;
        };
        match &entry.bound_op {
            Some(BoundExprOp::Literal(_)) | Some(BoundExprOp::Bytecode(_)) => true,
            Some(BoundExprOp::SelfEqLiteral(_)) => allow_self_eq,
            _ => false,
        }
    }

    /// Resolves `dfdl:outputNewLine` on `term` into a compact [`BytecodeNewLine`].
    fn resolve_output_nl(&self, term: &SemanticTerm) -> Option<BytecodeNewLine> {
        let Some(ext) = term.extended_framing(self.schema) else {
            return Some(BytecodeNewLine::Lf);
        };
        if let Some(onl) = ext.static_output_new_line {
            return match onl {
                super::format::OutputNewLine::Lf => Some(BytecodeNewLine::Lf),
                super::format::OutputNewLine::CrLf => Some(BytecodeNewLine::CrLf),
                super::format::OutputNewLine::Cr => Some(BytecodeNewLine::Cr),
                super::format::OutputNewLine::Nel | super::format::OutputNewLine::Ls => None,
            };
        }
        if ext.output_new_line.is_none() {
            Some(BytecodeNewLine::Lf)
        } else {
            None
        }
    }

    /// Classifies a single static ASCII byte delimiter handle if eligible.
    fn single_ascii_delim_byte(&self, delim: DelimiterKind, term: &SemanticTerm) -> Option<u8> {
        let DelimiterKind::Static(id) = delim else {
            return None;
        };
        if term.framing.ignore_case || term.framing.has_dynamic_encoding {
            return None;
        }
        let enc = self.schema.encoding(term.framing.encoding_id);
        if !matches!(enc, EncodingKind::Ascii | EncodingKind::Utf8) {
            return None;
        }
        let sd = self.schema.static_delim(id)?;
        if !sd.is_single_ascii_literal {
            return None;
        }
        let txt = sd.unparse_decoded_text.as_deref()?;
        let bytes = txt.as_bytes();
        (bytes.len() == 1).then_some(*bytes.first()?)
    }

    /// Classifies a sequence terminator as `None`, single static ASCII byte, or `%NL;`.
    fn classify_seq_terminator(&self, term: &SemanticTerm) -> Option<Option<DelimStop>> {
        match term.framing.terminator {
            DelimiterKind::None => Some(None),
            DelimiterKind::Static(id) => {
                if term.framing.ignore_case || term.framing.has_dynamic_encoding {
                    return None;
                }
                let enc = self.schema.encoding(term.framing.encoding_id);
                if !matches!(enc, EncodingKind::Ascii | EncodingKind::Utf8) {
                    return None;
                }
                let sd = self.schema.static_delim(id)?;
                if sd.raw.as_ref() == "%NL;" {
                    return Some(Some(DelimStop::Nl));
                }
                if sd.is_single_ascii_literal {
                    let txt = sd.unparse_decoded_text.as_deref()?;
                    let bytes = txt.as_bytes();
                    if bytes.len() == 1 {
                        return Some(Some(DelimStop::Byte(*bytes.first()?)));
                    }
                }
                None
            }
            DelimiterKind::Dynamic => None,
        }
    }

    /// Checks whether `term` qualifies as an unescaped delimited scalar field (e.g., CSV column).
    fn classify_delim_scalar(&self, term: &SemanticTerm) -> Option<BytecodeDelimScalarKind> {
        let SemanticTermKind::SimpleElement {
            simple_type,
            codec,
            occurrence,
            is_nillable,
            ..
        } = &term.kind
        else {
            return None;
        };
        if !occurrence.is_scalar
            || *is_nillable
            || term.stmt_flags.has_any()
            || term.framing.is_hidden
            || term.framing.escape_scheme_id.is_some()
            || term.framing.has_escape_scheme
            || !term.framing.initiator.is_none()
            || !term.framing.terminator.is_none()
            || !term.framing.separator.is_none()
            || term.framing.leading_skip_bits != 0
            || term.framing.trailing_skip_bits != 0
            || term.framing.alignment_bits > 8
            || term.framing.alignment_kind != AlignmentKind::Automatic
            || term.framing.parse_unparse_policy != ParseUnparsePolicy::Both
            || term.framing.text_trim_kind != TextTrimKind::None
            || term.framing.text_pad_kind != TextPadKind::None
            || term.framing.text_output_min_length != 0
            || term.framing.has_dynamic_encoding
            || term.framing.has_dynamic_byte_order
            || term.framing.has_dynamic_length
            || !super::arena_eligibility::extended_framing_ok(self.schema, term)
            || self
                .schema
                .expr_plan(term.id)
                .is_some_and(|ep| !ep.expr_ids.is_empty())
        {
            return None;
        }
        let enc = self.schema.encoding(term.framing.encoding_id);
        if !matches!(enc, EncodingKind::Ascii | EncodingKind::Utf8) {
            return None;
        }
        match codec {
            PhysicalCodecPlan::TextString {
                encoding: RuntimeValue::Static(c_enc),
                length_kind: LengthKind::Delimited,
                trim_kind: TextTrimKind::None,
                string_as_xml: false,
                ..
            } if *c_enc == *enc => Some(BytecodeDelimScalarKind::String {
                encoding: *enc,
                replace_invalid: !term.framing.encoding_error_policy_error,
            }),
            PhysicalCodecPlan::TextNumber {
                simple_type: c_st,
                encoding: RuntimeValue::Static(c_enc),
                rep: TextNumberRep::Standard,
                base: 10,
                trim_kind: TextTrimKind::None,
                ..
            } if *c_st == *simple_type
                && *c_enc == *enc
                && term.framing.length_kind == LengthKind::Delimited
                && matches!(
                    simple_type,
                    DfdlSimpleType::Byte
                        | DfdlSimpleType::Short
                        | DfdlSimpleType::Int
                        | DfdlSimpleType::Long
                        | DfdlSimpleType::UnsignedByte
                        | DfdlSimpleType::UnsignedShort
                        | DfdlSimpleType::UnsignedInt
                        | DfdlSimpleType::UnsignedLong
                ) =>
            {
                let tf = term.text_format(self.schema);
                let lax = tf.is_none_or(|t| {
                    t.text_number_check_policy == crate::types::TextNumberCheckPolicy::Lax
                });
                let mut grouping_size: u8 = 0;
                let mut grouping_sep: u8 = 0;
                if let Some(t) = tf {
                    if t.text_standard_zero_rep
                        .as_deref()
                        .is_some_and(|z| !z.is_empty())
                        || t.text_number_pad_character.is_some()
                    {
                        return None;
                    }
                    if let Some(pat) = t.compiled_number_pattern.as_deref() {
                        if pat.scale_pow10 != 0
                            || pat.has_vp
                            || pat.has_exp
                            || pat.any_affix_has_whitespace
                            || pat.any_subpat_allows_ws
                            || !pat.positive.prefix.clean.is_empty()
                            || !pat.positive.suffix.clean.is_empty()
                            || pat.positive.pad.is_some()
                        {
                            return None;
                        }
                        if !matches!(
                            pat.body_kind,
                            NumberBodyKind::Standard { has_exp: false, .. }
                        ) {
                            return None;
                        }
                        if pat.positive.body.contains('.')
                            && !matches!(
                                pat.positive.body.split_once('.'),
                                Some((_, frac)) if frac.bytes().all(|b| b == b'#')
                            )
                        {
                            return None;
                        }
                        let int_part = pat
                            .positive
                            .body
                            .split_once('.')
                            .map_or(pat.positive.body.as_str(), |(i, _)| i);
                        if int_part.bytes().filter(|&b| b == b'0').count() > 1 {
                            return None;
                        }
                        if let Some(neg) = pat.negative.as_ref() {
                            if neg.prefix.clean != "-"
                                || !neg.suffix.clean.is_empty()
                                || neg.pad.is_some()
                            {
                                return None;
                            }
                        }
                        if let Some((p, s)) = pat.grouping_sizes {
                            let sep_bytes = t.text_standard_grouping_separator.as_bytes();
                            if p != s
                                || p == 0
                                || p > 15
                                || sep_bytes.len() != 1
                                || !sep_bytes.is_ascii()
                            {
                                return None;
                            }
                            grouping_size = u8::try_from(p).ok()?;
                            grouping_sep = *sep_bytes.first()?;
                        }
                    }
                }
                Some(BytecodeDelimScalarKind::TextInt {
                    simple_type: *simple_type,
                    encoding: *enc,
                    lax,
                    grouping_size,
                    grouping_sep,
                })
            }
            _ => None,
        }
    }

    /// Returns the sole expression discriminator `ExprId` when `term` carries ONLY an
    /// arena-VM-ready `<dfdl:discriminator test="{ ... }"/>`.
    fn sole_expr_discriminator(&self, term: &SemanticTerm) -> Option<ExprId> {
        if !term.stmt_flags.has_expr_discriminator()
            || term.stmt_flags.has_pattern_discriminator()
            || term.stmt_flags.has_pattern_asserts()
            || term.stmt_flags.has_expr_asserts()
            || term.stmt_flags.has_set_variables()
            || term.stmt_flags.has_new_variable_instances()
        {
            return None;
        }
        let ep = self.schema.expr_plan(term.id)?;
        let eid = ep.discriminator_expr?;
        if ep.discriminator_msg_expr.is_some() || !self.expr_is_arena_vm_ready(eid, true) {
            return None;
        }
        Some(eid)
    }

    /// Checks whether a scalar simple element is an arena-VM-ready `dfdl:inputValueCalc`.
    fn classify_ivc_scalar(&self, term: &SemanticTerm) -> Option<(ExprId, DfdlSimpleType)> {
        let SemanticTermKind::SimpleElement {
            simple_type,
            occurrence,
            is_nillable,
            ..
        } = &term.kind
        else {
            return None;
        };
        if !occurrence.is_scalar
            || *is_nillable
            || !matches!(
                simple_type,
                DfdlSimpleType::Byte
                    | DfdlSimpleType::Short
                    | DfdlSimpleType::Int
                    | DfdlSimpleType::Long
                    | DfdlSimpleType::UnsignedByte
                    | DfdlSimpleType::UnsignedShort
                    | DfdlSimpleType::UnsignedInt
                    | DfdlSimpleType::UnsignedLong
                    | DfdlSimpleType::Boolean
                    | DfdlSimpleType::Float
                    | DfdlSimpleType::Double
            )
            || term.stmt_flags.has_any()
            || term.framing.is_hidden
            || term.framing.escape_scheme_id.is_some()
            || term.framing.has_escape_scheme
            || !term.framing.initiator.is_none()
            || !term.framing.terminator.is_none()
            || !term.framing.separator.is_none()
            || term.framing.leading_skip_bits != 0
            || term.framing.trailing_skip_bits != 0
            || !super::arena_eligibility::extended_framing_ok(self.schema, term)
        {
            return None;
        }
        let ep = self.schema.expr_plan(term.id)?;
        let eid = ep.ivc_expr?;
        if ep.expr_ids.len() != 1 || !self.expr_is_arena_vm_ready(eid, false) {
            return None;
        }
        Some((eid, *simple_type))
    }

    /// Checks whether a simple element is a dynamic explicit-byte-length ASCII/UTF-8 string.
    fn classify_dyn_len_string(&self, term: &SemanticTerm) -> Option<(ExprId, EncodingKind, bool)> {
        let SemanticTermKind::SimpleElement {
            codec, is_nillable, ..
        } = &term.kind
        else {
            return None;
        };
        if *is_nillable
            || term.stmt_flags.has_any()
            || term.framing.is_hidden
            || term.framing.escape_scheme_id.is_some()
            || term.framing.has_escape_scheme
            || !term.framing.initiator.is_none()
            || !term.framing.terminator.is_none()
            || !term.framing.separator.is_none()
            || term.framing.leading_skip_bits != 0
            || term.framing.trailing_skip_bits != 0
            || term.framing.alignment_kind != AlignmentKind::Automatic
            || term.framing.parse_unparse_policy != ParseUnparsePolicy::Both
            || term.framing.text_trim_kind != TextTrimKind::None
            || term.framing.text_pad_kind != TextPadKind::None
            || term.framing.text_output_min_length != 0
            || term.framing.truncate_specified_length_string
            || term.framing.has_dynamic_encoding
            || term.framing.has_dynamic_byte_order
            || !super::arena_eligibility::extended_framing_ok(self.schema, term)
        {
            return None;
        }
        let PhysicalCodecPlan::TextString {
            encoding: RuntimeValue::Static(enc),
            length_kind: LengthKind::Explicit,
            length_units: LengthUnits::Bytes,
            fixed_bit_length: None,
            trim_kind: TextTrimKind::None,
            string_as_xml: false,
            ..
        } = codec
        else {
            return None;
        };
        if !matches!(enc, EncodingKind::Ascii | EncodingKind::Utf8) {
            return None;
        }
        let ep = self.schema.expr_plan(term.id)?;
        let eid = ep.length_expr?;
        let allowed_count = usize::from(ep.length_expr.is_some())
            .saturating_add(usize::from(ep.occurs_count_expr.is_some()));
        if ep.expr_ids.len() != allowed_count
            || ep.ivc_expr.is_some()
            || ep.ovc_expr.is_some()
            || !self.expr_is_arena_vm_ready(eid, false)
        {
            return None;
        }
        Some((eid, *enc, !term.framing.encoding_error_policy_error))
    }

    /// Checks whether a term satisfies direct-arena framing/expr guards when `!assume_direct_eligible`.
    fn check_non_special_simple_parse(&self, term: &SemanticTerm, has_expr_disc: bool) -> bool {
        let SemanticTermKind::SimpleElement {
            codec,
            occurrence,
            is_nillable,
            ..
        } = &term.kind
        else {
            return false;
        };
        if *is_nillable
            || !super::arena_eligibility::simple_codec_supported(self.schema, term, codec)
            || !super::arena_eligibility::occurrence_ok(self.schema, term, occurrence, false, false)
        {
            return false;
        }
        if !has_expr_disc {
            return !term.stmt_flags.has_any()
                && super::arena_eligibility::framing_and_exprs_ok(self.schema, term, true, false);
        }
        let f = &term.framing;
        if f.is_hidden
            || f.escape_scheme_id.is_some()
            || !super::arena_eligibility::extended_framing_ok(self.schema, term)
            || f.leading_skip_bits != 0
            || f.trailing_skip_bits != 0
            || f.alignment_kind != AlignmentKind::Automatic
            || f.parse_unparse_policy != ParseUnparsePolicy::Both
            || !f.terminator.is_none()
            || !f.separator.is_none()
            || f.has_escape_scheme
            || f.has_dynamic_encoding
            || f.has_dynamic_byte_order
            || f.has_dynamic_length
            || super::arena_eligibility::static_ascii_initiator(self.schema, term).is_none()
        {
            return false;
        }
        if let Some(ep) = self.schema.expr_plan(term.id) {
            let allowed = usize::from(ep.discriminator_expr.is_some())
                .saturating_add(usize::from(ep.occurs_count_expr.is_some()));
            if ep.expr_ids.len() != allowed || ep.discriminator_msg_expr.is_some() {
                return false;
            }
        }
        true
    }

    /// Checks whether a complex element satisfies framing/occurrence guards when `!assume_direct_eligible`.
    fn check_complex_term(&self, term: &SemanticTerm, is_unparse: bool) -> bool {
        let SemanticTermKind::ComplexElement {
            occurrence,
            is_nillable,
            ..
        } = &term.kind
        else {
            return false;
        };
        if *is_nillable
            || !super::arena_eligibility::framing_and_exprs_ok(self.schema, term, true, is_unparse)
            || !super::arena_eligibility::occurrence_ok(
                self.schema,
                term,
                occurrence,
                true,
                is_unparse,
            )
        {
            return false;
        }
        if term.stmt_flags.has_any() {
            return !is_unparse
                && occurrence.occurs_count_kind == OccursCountKind::Implicit
                && occurrence.max_occurs != Some(1)
                && super::arena_eligibility::has_dot_pattern_discriminator_only(
                    self.schema,
                    term,
                    true,
                );
        }
        true
    }

    /// Returns the static initiator handle if present and statically compiled.
    #[inline]
    fn static_initiator(term: &SemanticTerm) -> Option<StaticDelimId> {
        match term.framing.initiator {
            DelimiterKind::Static(id) => Some(id),
            _ => None,
        }
    }

    /// Converts a term's `ContentBoundary` into the compact optional bit width carried in bytecode.
    ///
    /// Allows `ContentBoundary::Delimited` strictly for a terminator-free root complex element
    /// (per DFDL 1.0 §12.3.2, its content spans its child model group).
    #[inline]
    fn bytecode_expected_bits(
        boundary: ContentBoundary,
        allow_root_delimited: bool,
    ) -> Option<Option<u32>> {
        match boundary {
            ContentBoundary::FixedBits(b) => Some(Some(u32::try_from(b).ok()?)),
            ContentBoundary::Implicit => Some(None),
            ContentBoundary::Delimited if allow_root_delimited => Some(None),
            _ => None,
        }
    }

    /// Checks whether `term_id` is safe to emit as a single isolated `CallGeneral` subtree.
    ///
    /// Rejects non-scalar elements, hidden groups, subtrees with cross-subtree unparse
    /// suspensions or variable accesses, and any subtree carrying `inputValueCalc`,
    /// `outputValueCalc`, dynamic expressions, assertions/discriminators, or variable statements
    /// so `CallGeneral` never executes a relative path query against an empty `InfosetBuilder`.
    fn can_emit_call_general(&self, term_id: NodeId) -> bool {
        if !self.allow_hybrid {
            return false;
        }
        let Some(term) = self.schema.semantic_term(term_id) else {
            return false;
        };
        // Reject hidden subtrees or subtrees whose unparse may suspend across siblings.
        if term.framing.is_hidden {
            return false;
        }
        // Only scalar elements can run safely against an isolated single-element builder/wrapper.
        let is_scalar_elem = matches!(
            &term.kind,
            SemanticTermKind::SimpleElement { occurrence, .. }
                | SemanticTermKind::ComplexElement { occurrence, .. }
                if occurrence.is_scalar
        );
        if !is_scalar_elem {
            return false;
        }
        // Reject any local or descendant effect that may navigate outside the isolated subtree.
        if term
            .analysis
            .local_effects
            .intersects(HYBRID_CALL_GENERAL_FORBIDDEN_EFFECTS)
            || term
                .analysis
                .subtree_effects
                .intersects(HYBRID_CALL_GENERAL_FORBIDDEN_EFFECTS)
        {
            return false;
        }
        // Reject terms carrying lowered expressions on the term itself.
        if self
            .schema
            .expr_plan(term_id)
            .is_some_and(|ep| !ep.expr_ids.is_empty())
        {
            return false;
        }
        if let Some(sp) = self.schema.suspension_plan(term_id) {
            if sp.can_suspend_refined || !sp.writes_vars.is_empty() || !sp.reads_vars.is_empty() {
                return false;
            }
        }
        true
    }

    /// Checks whether a complex/simple occurrence has fixed, expression, or dot-pattern loop shape.
    fn classify_occ_loop(occ: &OccurrencePlan) -> Option<OccLoopShape> {
        if occ.is_scalar {
            return Some(OccLoopShape::Single);
        }
        match occ.occurs_count_kind {
            OccursCountKind::Fixed => Some(OccLoopShape::Fixed(occ.min_occurs)),
            OccursCountKind::Implicit if occ.max_occurs == Some(occ.min_occurs) => {
                Some(OccLoopShape::Fixed(occ.min_occurs))
            }
            OccursCountKind::Expression => {
                if let Some(c) = occ.occurs_count_constant {
                    Some(OccLoopShape::Fixed(c))
                } else {
                    Some(OccLoopShape::Expr)
                }
            }
            OccursCountKind::Parsed | OccursCountKind::Implicit => Some(OccLoopShape::DotPattern),
            OccursCountKind::StopValue => None,
        }
    }

    /// Emits parse bytecode for `term_id`, honoring `allow_hybrid` for top-level sequence members.
    fn emit_parse_term(&mut self, term_id: NodeId, depth: usize, in_root_seq: bool) -> Option<()> {
        if depth > MAX_COMPILE_GRAPH_DEPTH || self.visiting.contains(&term_id) {
            return None;
        }
        let term = self.schema.semantic_term(term_id)?;
        let next_depth = depth.saturating_add(1);

        // In hybrid mode, check whether a root-sequence child is direct-arena parse eligible.
        if in_root_seq
            && self.allow_hybrid
            && !super::arena_eligibility::subtree_supports_direct_arena_parse(self.schema, term_id)
        {
            if self.can_emit_call_general(term_id) {
                self.parse_ops.push(ParseOp::CallGeneral { term_id });
                self.has_general_calls = true;
                return Some(());
            }
            return None;
        }

        self.visiting.push(term_id);
        let res = self.emit_parse_term_body(term_id, term, depth, next_depth);
        self.visiting.pop();
        res
    }

    /// Inner body of `emit_parse_term` so early returns cannot leak `self.visiting`.
    fn emit_parse_term_body(
        &mut self,
        term_id: NodeId,
        term: &SemanticTerm,
        depth: usize,
        next_depth: usize,
    ) -> Option<()> {
        match &term.kind {
            SemanticTermKind::SimpleElement { occurrence, .. } => {
                self.has_direct_member = true;
                let qname_idx = self.intern_qname(&term.name)?;
                // Check IVC first (parse evaluates expression; no wire bits consumed).
                if let Some((expr_id, simple_type)) = self.classify_ivc_scalar(term) {
                    self.parse_ops.push(ParseOp::EvalInputValueCalc {
                        term_id,
                        qname_idx,
                        expr_id,
                        simple_type,
                    });
                    return Some(());
                }
                // Check dynamic explicit-byte-length ASCII/UTF-8 string.
                let dyn_str = self.classify_dyn_len_string(term);
                let disc_expr = if dyn_str.is_some() {
                    None
                } else {
                    self.sole_expr_discriminator(term)
                };
                if dyn_str.is_none()
                    && !self.assume_direct_eligible
                    && !self.check_non_special_simple_parse(term, disc_expr.is_some())
                {
                    return None;
                }
                if dyn_str.is_some()
                    && !super::arena_eligibility::occurrence_ok(
                        self.schema,
                        term,
                        occurrence,
                        false,
                        false,
                    )
                {
                    return None;
                }
                let emit_elem = |this: &mut Self| {
                    if let Some((length_expr_id, encoding, replace_invalid)) = dyn_str {
                        this.parse_ops.push(ParseOp::ParseDynLenString {
                            term_id,
                            qname_idx,
                            length_expr_id,
                            encoding,
                            replace_invalid,
                        });
                    } else {
                        this.parse_ops
                            .push(ParseOp::ParseSimpleElement { term_id, qname_idx });
                        if let Some(expr_id) = disc_expr {
                            this.parse_ops.push(ParseOp::EvalDiscriminator { expr_id });
                        }
                    }
                };
                let loop_shape = Self::classify_occ_loop(occurrence)?;
                match loop_shape {
                    OccLoopShape::Single => {
                        emit_elem(self);
                    }
                    OccLoopShape::Fixed(cnt) => {
                        let cnt_u32 = u32::try_from(cnt).ok()?;
                        if cnt_u32 > 0 {
                            if self.loop_depth >= MAX_BYTECODE_VM_LOOPS {
                                return None;
                            }
                            let begin_pc = u32::try_from(self.parse_ops.len()).ok()?;
                            self.parse_ops.push(ParseOp::LoopFixedBegin {
                                count: cnt_u32,
                                end_pc: 0,
                            });
                            emit_elem(self);
                            self.parse_ops.push(ParseOp::LoopEnd { begin_pc });
                            let end_pc = u32::try_from(self.parse_ops.len()).ok()?;
                            if let Some(ParseOp::LoopFixedBegin { end_pc: dst, .. }) =
                                self.parse_ops.get_mut(begin_pc as usize)
                            {
                                *dst = end_pc;
                            }
                        }
                    }
                    OccLoopShape::Expr => {
                        if self.loop_depth >= MAX_BYTECODE_VM_LOOPS {
                            return None;
                        }
                        let begin_pc = u32::try_from(self.parse_ops.len()).ok()?;
                        self.parse_ops
                            .push(ParseOp::LoopExprBegin { term_id, end_pc: 0 });
                        emit_elem(self);
                        self.parse_ops.push(ParseOp::LoopEnd { begin_pc });
                        let end_pc = u32::try_from(self.parse_ops.len()).ok()?;
                        if let Some(ParseOp::LoopExprBegin { end_pc: dst, .. }) =
                            self.parse_ops.get_mut(begin_pc as usize)
                        {
                            *dst = end_pc;
                        }
                    }
                    OccLoopShape::DotPattern => return None,
                }
                Some(())
            }
            SemanticTermKind::ComplexElement {
                child_id,
                occurrence,
                ..
            } => {
                if self.frame_depth >= MAX_BYTECODE_VM_FRAMES
                    || (!self.assume_direct_eligible && !self.check_complex_term(term, false))
                {
                    return None;
                }
                let qname_idx = self.intern_qname(&term.name)?;
                let align_bits = u16::try_from(term.framing.alignment_bits.max(1)).ok()?;
                let leading_skip_bits = u32::try_from(term.framing.leading_skip_bits).ok()?;
                let trailing_skip_bits = u32::try_from(term.framing.trailing_skip_bits).ok()?;
                let initiator = Self::static_initiator(term);
                let allow_root_delimited = depth == 0 && term.framing.terminator.is_none();
                let expected_bits = Self::bytecode_expected_bits(
                    term.framing.content_boundary,
                    allow_root_delimited,
                )?;
                let loop_shape = Self::classify_occ_loop(occurrence)?;
                let begin_pc_opt = match loop_shape {
                    OccLoopShape::Single => None,
                    OccLoopShape::Fixed(cnt) => {
                        let cnt_u32 = u32::try_from(cnt).ok()?;
                        if cnt_u32 == 0 {
                            return Some(());
                        }
                        if self.loop_depth >= MAX_BYTECODE_VM_LOOPS {
                            return None;
                        }
                        let b = u32::try_from(self.parse_ops.len()).ok()?;
                        self.parse_ops.push(ParseOp::LoopFixedBegin {
                            count: cnt_u32,
                            end_pc: 0,
                        });
                        Some(b)
                    }
                    OccLoopShape::Expr => {
                        if self.loop_depth >= MAX_BYTECODE_VM_LOOPS {
                            return None;
                        }
                        let b = u32::try_from(self.parse_ops.len()).ok()?;
                        self.parse_ops
                            .push(ParseOp::LoopExprBegin { term_id, end_pc: 0 });
                        Some(b)
                    }
                    OccLoopShape::DotPattern => {
                        if self.loop_depth >= MAX_BYTECODE_VM_LOOPS {
                            return None;
                        }
                        let min_o = u32::try_from(occurrence.min_occurs).ok()?;
                        let max_o = match occurrence.max_occurs {
                            Some(m) => Some(u32::try_from(m).ok()?),
                            None => None,
                        };
                        let b = u32::try_from(self.parse_ops.len()).ok()?;
                        self.parse_ops.push(ParseOp::LoopDotPatternBegin {
                            term_id,
                            min_occurs: min_o,
                            max_occurs: max_o,
                            end_pc: 0,
                        });
                        Some(b)
                    }
                };
                self.parse_ops.push(ParseOp::EnterComplex {
                    term_id,
                    qname_idx,
                    align_bits,
                    leading_skip_bits,
                    initiator,
                    bit_order: term.framing.bit_order,
                    expected_bits,
                });
                self.frame_depth = self.frame_depth.saturating_add(1);
                if begin_pc_opt.is_some() {
                    self.loop_depth = self.loop_depth.saturating_add(1);
                }
                let child_res = self.emit_parse_term(*child_id, next_depth, false);
                if begin_pc_opt.is_some() {
                    self.loop_depth = self.loop_depth.saturating_sub(1);
                }
                self.frame_depth = self.frame_depth.saturating_sub(1);
                child_res?;
                self.parse_ops.push(ParseOp::ExitComplex {
                    qname_idx,
                    trailing_skip_bits,
                });
                if let Some(begin_pc) = begin_pc_opt {
                    self.parse_ops.push(ParseOp::LoopEnd { begin_pc });
                    let end_pc = u32::try_from(self.parse_ops.len()).ok()?;
                    if let Some(
                        ParseOp::LoopFixedBegin { end_pc: dst, .. }
                        | ParseOp::LoopExprBegin { end_pc: dst, .. }
                        | ParseOp::LoopDotPatternBegin { end_pc: dst, .. },
                    ) = self.parse_ops.get_mut(begin_pc as usize)
                    {
                        *dst = end_pc;
                    }
                }
                Some(())
            }
            SemanticTermKind::Sequence(seq) => {
                if seq.kind != SequenceKind::Ordered {
                    return None;
                }
                if !seq.separator.is_none() {
                    // Delimited infix sequence fast path (e.g., CSV rows with `%NL;` terminator).
                    if seq.separator_position != SeparatorPosition::Infix
                        || seq.separator_policy != SeparatorSuppressionPolicy::Never
                        || seq.initiated_content
                        || term.stmt_flags.has_any()
                        || term.framing.escape_scheme_id.is_some()
                        || term.framing.has_escape_scheme
                        || !term.framing.initiator.is_none()
                        || term.framing.leading_skip_bits != 0
                        || term.framing.trailing_skip_bits != 0
                        || term.framing.alignment_bits > 8
                        || term.framing.alignment_kind != AlignmentKind::Automatic
                        || term.framing.parse_unparse_policy != ParseUnparsePolicy::Both
                        || seq.members.is_empty()
                    {
                        return None;
                    }
                    let sep_byte = self.single_ascii_delim_byte(seq.separator, term)?;
                    let seq_term = self.classify_seq_terminator(term)?;
                    let can_be_missing = term.framing.document_final_terminator_can_be_missing;
                    let (term_byte, term_is_nl) = match seq_term {
                        None => (None, false),
                        Some(DelimStop::Byte(b)) => (Some(b), false),
                        Some(DelimStop::Nl) => (None, true),
                    };
                    let last_idx = seq.members.len().saturating_sub(1);
                    for (idx, mp) in seq.members.iter().enumerate() {
                        let mterm = self.schema.semantic_term(mp.member_id)?;
                        let kind = self.classify_delim_scalar(mterm)?;
                        let qname_idx = self.intern_qname(&mterm.name)?;
                        let is_last = idx == last_idx;
                        let (stop_byte, has_stop_byte, stop_on_nl, allow_eof) = if !is_last {
                            (sep_byte, true, term_is_nl, false)
                        } else {
                            (
                                term_byte.unwrap_or(0),
                                term_byte.is_some(),
                                term_is_nl,
                                seq_term.is_none() || can_be_missing,
                            )
                        };
                        self.has_direct_member = true;
                        self.parse_ops.push(ParseOp::ParseDelimitedScalar {
                            term_id: mp.member_id,
                            qname_idx,
                            kind,
                            stop_byte,
                            has_stop_byte,
                            stop_on_nl,
                            allow_eof,
                        });
                        if !is_last {
                            self.parse_ops.push(ParseOp::ConsumeByte { byte: sep_byte });
                        }
                    }
                    match seq_term {
                        None => {}
                        Some(DelimStop::Byte(b)) => {
                            self.parse_ops.push(ParseOp::ConsumeByte { byte: b });
                        }
                        Some(DelimStop::Nl) => {
                            self.parse_ops.push(ParseOp::ConsumeNl { can_be_missing });
                        }
                    }
                    return Some(());
                }
                if !self.assume_direct_eligible
                    && (term.stmt_flags.has_any()
                        || !super::arena_eligibility::framing_and_exprs_ok(
                            self.schema,
                            term,
                            false,
                            false,
                        ))
                {
                    return None;
                }
                let align_bits = u16::try_from(term.framing.alignment_bits.max(1)).ok()?;
                let skip_bits = u32::try_from(term.framing.leading_skip_bits).ok()?;
                if align_bits > 1 || skip_bits > 0 {
                    self.parse_ops.push(ParseOp::ApplyFraming {
                        align_bits,
                        skip_bits,
                        bit_order: term.framing.bit_order,
                    });
                }
                if let Some(delim_id) = Self::static_initiator(term) {
                    self.parse_ops
                        .push(ParseOp::ConsumeInitiator { term_id, delim_id });
                }
                if let Some(ref fb) = seq.fixed_binary {
                    let name_table_idx = self.intern_fixed_seq_names(term_id, fb)?;
                    self.has_direct_member = true;
                    self.parse_ops.push(ParseOp::RunFixedBinarySeq {
                        seq_term_id: term_id,
                        name_table_idx,
                    });
                } else {
                    let is_root_seq = depth == 1 && self.allow_hybrid;
                    for mp in &seq.members {
                        self.emit_parse_term(mp.member_id, next_depth, is_root_seq)?;
                    }
                }
                let trailing_skip = u32::try_from(term.framing.trailing_skip_bits).ok()?;
                if trailing_skip > 0 {
                    self.parse_ops.push(ParseOp::ApplyFraming {
                        align_bits: 1,
                        skip_bits: trailing_skip,
                        bit_order: term.framing.bit_order,
                    });
                }
                Some(())
            }
            SemanticTermKind::Choice(ch) => {
                if !self.assume_direct_eligible
                    && (ch.choice_length_kind != LengthKind::Implicit
                        || ch.initiated_content
                        || term.stmt_flags.has_any()
                        || term.framing.escape_scheme_id.is_some()
                        || term.framing.has_escape_scheme
                        || !term.framing.terminator.is_none()
                        || !term.framing.separator.is_none()
                        || term.framing.leading_skip_bits != 0
                        || term.framing.trailing_skip_bits != 0)
                {
                    return None;
                }
                let align_bits = u16::try_from(term.framing.alignment_bits.max(1)).ok()?;
                let skip_bits = u32::try_from(term.framing.leading_skip_bits).ok()?;
                if align_bits > 1 || skip_bits > 0 {
                    self.parse_ops.push(ParseOp::ApplyFraming {
                        align_bits,
                        skip_bits,
                        bit_order: term.framing.bit_order,
                    });
                }
                if let Some(delim_id) = Self::static_initiator(term) {
                    self.parse_ops
                        .push(ParseOp::ConsumeInitiator { term_id, delim_id });
                }
                if let ChoiceParseDispatch::Direct {
                    key_ranges,
                    lookahead: Some(la),
                    ..
                } = &ch.parse_dispatch
                {
                    let table_idx = u16::try_from(self.lookahead_tables.len()).ok()?;
                    // Reserve this choice's table slot BEFORE recursing into branches so nested
                    // `xs:choice` groups cannot steal `table_idx`.
                    self.lookahead_tables.push(BytecodeLookAheadTable {
                        choice_term_id: term_id,
                        entries: Box::new([]),
                        spec: Some(BytecodeLookAheadSpec {
                            lookahead: (**la).clone(),
                            key_ranges: key_ranges.clone().into_boxed_slice(),
                        }),
                    });
                    self.parse_ops.push(ParseOp::ChoiceLookAhead {
                        choice_term_id: term_id,
                        table_idx,
                    });
                    let mut entries = Vec::with_capacity(ch.branches.len());
                    let mut jump_patches = Vec::with_capacity(ch.branches.len());
                    for br in &ch.branches {
                        let branch_pc = u32::try_from(self.parse_ops.len()).ok()?;
                        entries.push(BytecodeLookAheadEntry {
                            branch_id: br.branch_id,
                            target_pc: branch_pc,
                        });
                        self.emit_parse_term(br.branch_id, next_depth, false)?;
                        let j_pc = u32::try_from(self.parse_ops.len()).ok()?;
                        self.parse_ops.push(ParseOp::Jump(0));
                        jump_patches.push(j_pc);
                    }
                    let after_choice = u32::try_from(self.parse_ops.len()).ok()?;
                    for j_pc in jump_patches {
                        if let Some(ParseOp::Jump(dst)) = self.parse_ops.get_mut(j_pc as usize) {
                            *dst = after_choice;
                        }
                    }
                    if let Some(tbl) = self.lookahead_tables.get_mut(usize::from(table_idx)) {
                        tbl.entries = entries.into_boxed_slice();
                    }
                    return Some(());
                }
                // Speculative `xs:choice` lowered to `PushPoU` / branch / `PopPoU` / `FailChoice`.
                if self.pou_depth >= MAX_BYTECODE_VM_POUS || ch.branches.is_empty() {
                    return None;
                }
                let mut jump_patches = Vec::with_capacity(ch.branches.len());
                self.pou_depth = self.pou_depth.saturating_add(1);
                let mut ok = true;
                for br in &ch.branches {
                    let Some(pou_pc) = u32::try_from(self.parse_ops.len()).ok() else {
                        ok = false;
                        break;
                    };
                    self.parse_ops.push(ParseOp::PushPoU { fail_pc: 0 });
                    if self
                        .emit_parse_term(br.branch_id, next_depth, false)
                        .is_none()
                    {
                        ok = false;
                        break;
                    }
                    self.parse_ops.push(ParseOp::PopPoU);
                    let Some(j_pc) = u32::try_from(self.parse_ops.len()).ok() else {
                        ok = false;
                        break;
                    };
                    self.parse_ops.push(ParseOp::Jump(0));
                    jump_patches.push(j_pc);
                    let Some(next_pc) = u32::try_from(self.parse_ops.len()).ok() else {
                        ok = false;
                        break;
                    };
                    if let Some(ParseOp::PushPoU { fail_pc }) =
                        self.parse_ops.get_mut(pou_pc as usize)
                    {
                        *fail_pc = next_pc;
                    }
                }
                self.pou_depth = self.pou_depth.saturating_sub(1);
                if !ok {
                    return None;
                }
                self.parse_ops.push(ParseOp::FailChoice {
                    choice_term_id: term_id,
                });
                let after_choice = u32::try_from(self.parse_ops.len()).ok()?;
                for j_pc in jump_patches {
                    if let Some(ParseOp::Jump(dst)) = self.parse_ops.get_mut(j_pc as usize) {
                        *dst = after_choice;
                    }
                }
                Some(())
            }
            SemanticTermKind::GroupRef(gr) => {
                if !gr.is_transparent || gr.chain_is_hidden {
                    return None;
                }
                self.emit_parse_term(gr.ultimate_target, next_depth, false)
            }
        }
    }

    /// Emits unparse bytecode for `term_id`, honoring `allow_hybrid` for top-level sequence members.
    fn emit_unparse_term(
        &mut self,
        term_id: NodeId,
        depth: usize,
        in_root_seq: bool,
    ) -> Option<()> {
        if depth > MAX_COMPILE_GRAPH_DEPTH || self.visiting.contains(&term_id) {
            return None;
        }
        let term = self.schema.semantic_term(term_id)?;
        let next_depth = depth.saturating_add(1);

        if in_root_seq
            && self.allow_hybrid
            && !super::arena_eligibility::subtree_supports_direct_arena_unparse(
                self.schema,
                term_id,
            )
        {
            if self.can_emit_call_general(term_id) {
                self.unparse_ops.push(UnparseOp::CallGeneral { term_id });
                self.has_general_calls = true;
                return Some(());
            }
            return None;
        }

        self.visiting.push(term_id);
        let res = self.emit_unparse_term_body(term_id, term, depth, next_depth);
        self.visiting.pop();
        res
    }

    /// Inner body of `emit_unparse_term` so early returns cannot leak `self.visiting`.
    fn emit_unparse_term_body(
        &mut self,
        term_id: NodeId,
        term: &SemanticTerm,
        depth: usize,
        next_depth: usize,
    ) -> Option<()> {
        match &term.kind {
            SemanticTermKind::SimpleElement {
                codec,
                occurrence,
                is_nillable,
                ..
            } => {
                self.has_direct_member = true;
                let qname_idx = self.intern_qname(&term.name)?;
                // `dfdl:inputValueCalc` consumes optional infoset node and emits 0 wire bits.
                if self.classify_ivc_scalar(term).is_some() {
                    self.unparse_ops
                        .push(UnparseOp::SkipInputValueCalc { qname_idx });
                    return Some(());
                }
                let dyn_str = self.classify_dyn_len_string(term);
                if dyn_str.is_none() && !self.assume_direct_eligible {
                    let has_only_parse_disc = self.sole_expr_discriminator(term).is_some();
                    if *is_nillable
                        || !super::arena_eligibility::simple_codec_supported(
                            self.schema,
                            term,
                            codec,
                        )
                        || !super::arena_eligibility::occurrence_ok(
                            self.schema,
                            term,
                            occurrence,
                            false,
                            true,
                        )
                    {
                        return None;
                    }
                    if has_only_parse_disc {
                        if !self.check_non_special_simple_parse(term, true) {
                            return None;
                        }
                    } else if term.stmt_flags.has_any()
                        || !super::arena_eligibility::framing_and_exprs_ok(
                            self.schema,
                            term,
                            true,
                            true,
                        )
                    {
                        return None;
                    }
                }
                let min_o = u32::try_from(occurrence.min_occurs).ok()?;
                let max_o = match occurrence.max_occurs {
                    Some(m) => Some(u32::try_from(m).ok()?),
                    None => None,
                };
                let is_expr_array = occurrence.occurs_count_kind == OccursCountKind::Expression
                    && !occurrence.is_scalar;
                let fill_byte = term.framing.fill_byte;
                let emit_elem = |this: &mut Self| {
                    if let Some((length_expr_id, encoding, replace_invalid)) = dyn_str {
                        this.unparse_ops.push(UnparseOp::UnparseDynLenString {
                            term_id,
                            qname_idx,
                            length_expr_id,
                            encoding,
                            replace_invalid,
                            fill_byte,
                        });
                    } else {
                        this.unparse_ops
                            .push(UnparseOp::UnparseSimpleElement { term_id, qname_idx });
                    }
                };
                let unparse_shape = if is_expr_array {
                    // Per GFD.240 §16.1.4, unparse MUST consume all matching infoset occurrences
                    // for `occursCountKind="expression"` arrays rather than evaluating `occursCount`.
                    OccLoopShape::Expr
                } else {
                    Self::classify_occ_loop(occurrence)?
                };
                match unparse_shape {
                    OccLoopShape::Single => {
                        emit_elem(self);
                    }
                    OccLoopShape::Fixed(cnt) => {
                        let cnt_u32 = u32::try_from(cnt).ok()?;
                        if cnt_u32 > 0 {
                            if self.loop_depth >= MAX_BYTECODE_VM_LOOPS {
                                return None;
                            }
                            let begin_pc = u32::try_from(self.unparse_ops.len()).ok()?;
                            self.unparse_ops.push(UnparseOp::LoopFixedBegin {
                                count: cnt_u32,
                                min_occurs: min_o,
                                max_occurs: max_o,
                                term_id,
                                end_pc: 0,
                            });
                            emit_elem(self);
                            self.unparse_ops.push(UnparseOp::LoopEnd { begin_pc });
                            let end_pc = u32::try_from(self.unparse_ops.len()).ok()?;
                            if let Some(UnparseOp::LoopFixedBegin { end_pc: dst, .. }) =
                                self.unparse_ops.get_mut(begin_pc as usize)
                            {
                                *dst = end_pc;
                            }
                        }
                    }
                    OccLoopShape::Expr | OccLoopShape::DotPattern => {
                        if self.loop_depth >= MAX_BYTECODE_VM_LOOPS {
                            return None;
                        }
                        let begin_pc = u32::try_from(self.unparse_ops.len()).ok()?;
                        self.unparse_ops.push(UnparseOp::LoopArenaCountBegin {
                            term_id,
                            qname_idx,
                            min_occurs: min_o,
                            max_occurs: max_o,
                            is_expr_array,
                            end_pc: 0,
                        });
                        emit_elem(self);
                        self.unparse_ops.push(UnparseOp::LoopEnd { begin_pc });
                        let end_pc = u32::try_from(self.unparse_ops.len()).ok()?;
                        if let Some(UnparseOp::LoopArenaCountBegin { end_pc: dst, .. }) =
                            self.unparse_ops.get_mut(begin_pc as usize)
                        {
                            *dst = end_pc;
                        }
                    }
                }
                Some(())
            }
            SemanticTermKind::ComplexElement {
                child_id,
                occurrence,
                ..
            } => {
                if self.frame_depth >= MAX_BYTECODE_VM_FRAMES
                    || (!self.assume_direct_eligible && !self.check_complex_term(term, true))
                {
                    return None;
                }
                let qname_idx = self.intern_qname(&term.name)?;
                let align_bits = u16::try_from(term.framing.alignment_bits.max(1)).ok()?;
                let leading_skip_bits = u32::try_from(term.framing.leading_skip_bits).ok()?;
                let trailing_skip_bits = u32::try_from(term.framing.trailing_skip_bits).ok()?;
                let fill_byte = term.framing.fill_byte;
                let initiator = Self::static_initiator(term);
                let allow_root_delimited = depth == 0 && term.framing.terminator.is_none();
                let expected_bits = Self::bytecode_expected_bits(
                    term.framing.content_boundary,
                    allow_root_delimited,
                )?;
                let min_o = u32::try_from(occurrence.min_occurs).ok()?;
                let max_o = match occurrence.max_occurs {
                    Some(m) => Some(u32::try_from(m).ok()?),
                    None => None,
                };
                let is_expr_array = occurrence.occurs_count_kind == OccursCountKind::Expression
                    && !occurrence.is_scalar;
                let unparse_shape = if is_expr_array {
                    // Per GFD.240 §16.1.4, unparse consumes all matching infoset occurrences.
                    OccLoopShape::Expr
                } else {
                    Self::classify_occ_loop(occurrence)?
                };
                let begin_pc_opt = match unparse_shape {
                    OccLoopShape::Single => None,
                    OccLoopShape::Fixed(cnt) => {
                        let cnt_u32 = u32::try_from(cnt).ok()?;
                        if cnt_u32 == 0 {
                            return Some(());
                        }
                        if self.loop_depth >= MAX_BYTECODE_VM_LOOPS {
                            return None;
                        }
                        let b = u32::try_from(self.unparse_ops.len()).ok()?;
                        self.unparse_ops.push(UnparseOp::LoopFixedBegin {
                            count: cnt_u32,
                            min_occurs: min_o,
                            max_occurs: max_o,
                            term_id,
                            end_pc: 0,
                        });
                        Some(b)
                    }
                    OccLoopShape::Expr | OccLoopShape::DotPattern => {
                        if self.loop_depth >= MAX_BYTECODE_VM_LOOPS {
                            return None;
                        }
                        let b = u32::try_from(self.unparse_ops.len()).ok()?;
                        self.unparse_ops.push(UnparseOp::LoopArenaCountBegin {
                            term_id,
                            qname_idx,
                            min_occurs: min_o,
                            max_occurs: max_o,
                            is_expr_array,
                            end_pc: 0,
                        });
                        Some(b)
                    }
                };
                self.unparse_ops.push(UnparseOp::EnterComplex {
                    term_id,
                    qname_idx,
                    align_bits,
                    leading_skip_bits,
                    fill_byte,
                    initiator,
                    bit_order: term.framing.bit_order,
                    expected_bits,
                });
                self.frame_depth = self.frame_depth.saturating_add(1);
                if begin_pc_opt.is_some() {
                    self.loop_depth = self.loop_depth.saturating_add(1);
                }
                let child_res = self.emit_unparse_term(*child_id, next_depth, false);
                if begin_pc_opt.is_some() {
                    self.loop_depth = self.loop_depth.saturating_sub(1);
                }
                self.frame_depth = self.frame_depth.saturating_sub(1);
                child_res?;
                self.unparse_ops.push(UnparseOp::ExitComplex {
                    qname_idx,
                    trailing_skip_bits,
                    fill_byte,
                });
                if let Some(begin_pc) = begin_pc_opt {
                    self.unparse_ops.push(UnparseOp::LoopEnd { begin_pc });
                    let end_pc = u32::try_from(self.unparse_ops.len()).ok()?;
                    if let Some(
                        UnparseOp::LoopFixedBegin { end_pc: dst, .. }
                        | UnparseOp::LoopArenaCountBegin { end_pc: dst, .. },
                    ) = self.unparse_ops.get_mut(begin_pc as usize)
                    {
                        *dst = end_pc;
                    }
                }
                Some(())
            }
            SemanticTermKind::Sequence(seq) => {
                if seq.kind != SequenceKind::Ordered {
                    return None;
                }
                if !seq.separator.is_none() {
                    if seq.separator_position != SeparatorPosition::Infix
                        || seq.separator_policy != SeparatorSuppressionPolicy::Never
                        || seq.initiated_content
                        || term.stmt_flags.has_any()
                        || term.framing.escape_scheme_id.is_some()
                        || term.framing.has_escape_scheme
                        || !term.framing.initiator.is_none()
                        || term.framing.leading_skip_bits != 0
                        || term.framing.trailing_skip_bits != 0
                        || term.framing.alignment_bits > 8
                        || term.framing.alignment_kind != AlignmentKind::Automatic
                        || term.framing.parse_unparse_policy != ParseUnparsePolicy::Both
                        || seq.members.is_empty()
                    {
                        return None;
                    }
                    let sep_byte = self.single_ascii_delim_byte(seq.separator, term)?;
                    let seq_term = self.classify_seq_terminator(term)?;
                    let output_nl = if matches!(seq_term, Some(DelimStop::Nl)) {
                        self.resolve_output_nl(term)?
                    } else {
                        BytecodeNewLine::Lf
                    };
                    let last_idx = seq.members.len().saturating_sub(1);
                    for (idx, mp) in seq.members.iter().enumerate() {
                        let mterm = self.schema.semantic_term(mp.member_id)?;
                        let kind = self.classify_delim_scalar(mterm)?;
                        let qname_idx = self.intern_qname(&mterm.name)?;
                        self.has_direct_member = true;
                        self.unparse_ops.push(UnparseOp::UnparseDelimitedScalar {
                            term_id: mp.member_id,
                            qname_idx,
                            kind,
                        });
                        if idx < last_idx {
                            self.unparse_ops
                                .push(UnparseOp::WriteByte { byte: sep_byte });
                        }
                    }
                    match seq_term {
                        None => {}
                        Some(DelimStop::Byte(b)) => {
                            self.unparse_ops.push(UnparseOp::WriteByte { byte: b });
                        }
                        Some(DelimStop::Nl) => {
                            self.unparse_ops.push(UnparseOp::WriteNl { output_nl });
                        }
                    }
                    return Some(());
                }
                if !self.assume_direct_eligible
                    && (term.stmt_flags.has_any()
                        || !super::arena_eligibility::framing_and_exprs_ok(
                            self.schema,
                            term,
                            false,
                            true,
                        ))
                {
                    return None;
                }
                let align_bits = u16::try_from(term.framing.alignment_bits.max(1)).ok()?;
                let skip_bits = u32::try_from(term.framing.leading_skip_bits).ok()?;
                if align_bits > 1 || skip_bits > 0 {
                    self.unparse_ops.push(UnparseOp::ApplyFraming {
                        align_bits,
                        skip_bits,
                        fill_byte: term.framing.fill_byte,
                        bit_order: term.framing.bit_order,
                    });
                }
                if let Some(delim_id) = Self::static_initiator(term) {
                    self.unparse_ops
                        .push(UnparseOp::WriteInitiator { term_id, delim_id });
                }
                if let Some(ref fb) = seq.fixed_binary {
                    let name_table_idx = self.intern_fixed_seq_names(term_id, fb)?;
                    self.has_direct_member = true;
                    self.unparse_ops.push(UnparseOp::RunFixedBinarySeq {
                        seq_term_id: term_id,
                        name_table_idx,
                    });
                } else {
                    let is_root_seq = depth == 1 && self.allow_hybrid;
                    for mp in &seq.members {
                        self.emit_unparse_term(mp.member_id, next_depth, is_root_seq)?;
                    }
                }
                let trailing_skip = u32::try_from(term.framing.trailing_skip_bits).ok()?;
                if trailing_skip > 0 {
                    self.unparse_ops.push(UnparseOp::ApplyFraming {
                        align_bits: 1,
                        skip_bits: trailing_skip,
                        fill_byte: term.framing.fill_byte,
                        bit_order: term.framing.bit_order,
                    });
                }
                Some(())
            }
            SemanticTermKind::Choice(ch) => {
                if !self.assume_direct_eligible
                    && (ch.choice_length_kind != LengthKind::Implicit
                        || ch.initiated_content
                        || term.stmt_flags.has_any()
                        || term.framing.escape_scheme_id.is_some()
                        || term.framing.has_escape_scheme
                        || !term.framing.terminator.is_none()
                        || !term.framing.separator.is_none()
                        || term.framing.leading_skip_bits != 0
                        || term.framing.trailing_skip_bits != 0)
                {
                    return None;
                }
                let align_bits = u16::try_from(term.framing.alignment_bits.max(1)).ok()?;
                let skip_bits = u32::try_from(term.framing.leading_skip_bits).ok()?;
                if align_bits > 1 || skip_bits > 0 {
                    self.unparse_ops.push(UnparseOp::ApplyFraming {
                        align_bits,
                        skip_bits,
                        fill_byte: term.framing.fill_byte,
                        bit_order: term.framing.bit_order,
                    });
                }
                if let Some(delim_id) = Self::static_initiator(term) {
                    self.unparse_ops
                        .push(UnparseOp::WriteInitiator { term_id, delim_id });
                }
                let table_idx = u16::try_from(self.unparse_choice_tables.len()).ok()?;
                // Reserve this choice's table slot BEFORE recursing into branches so nested
                // `xs:choice` groups cannot steal `table_idx`.
                self.unparse_choice_tables.push(BytecodeUnparseChoiceTable {
                    choice_term_id: term_id,
                    entries: Box::new([]),
                });
                self.unparse_ops.push(UnparseOp::ChoiceSelect {
                    choice_term_id: term_id,
                    table_idx,
                });
                let mut entries = Vec::with_capacity(ch.branches.len());
                let mut jump_patches = Vec::with_capacity(ch.branches.len());
                let mut all_distinct_qnames = true;
                for br in &ch.branches {
                    let branch_pc = u32::try_from(self.unparse_ops.len()).ok()?;
                    let first_qname_idx =
                        match self.schema.semantic_term(br.branch_id).map(|t| &t.kind) {
                            Some(
                                SemanticTermKind::SimpleElement { .. }
                                | SemanticTermKind::ComplexElement { .. },
                            ) => self
                                .schema
                                .semantic_term(br.branch_id)
                                .and_then(|t| self.intern_qname(&t.name)),
                            _ => None,
                        };
                    if let Some(qid) = first_qname_idx {
                        if entries
                            .iter()
                            .any(|e: &BytecodeUnparseChoiceEntry| e.first_qname_idx == Some(qid))
                        {
                            all_distinct_qnames = false;
                        }
                    } else {
                        all_distinct_qnames = false;
                    }
                    entries.push(BytecodeUnparseChoiceEntry {
                        branch_id: br.branch_id,
                        target_pc: branch_pc,
                        first_qname_idx,
                    });
                    self.emit_unparse_term(br.branch_id, next_depth, false)?;
                    let j_pc = u32::try_from(self.unparse_ops.len()).ok()?;
                    self.unparse_ops.push(UnparseOp::Jump(0));
                    jump_patches.push(j_pc);
                }
                if !all_distinct_qnames {
                    for e in &mut entries {
                        e.first_qname_idx = None;
                    }
                }
                let after_choice = u32::try_from(self.unparse_ops.len()).ok()?;
                for j_pc in jump_patches {
                    if let Some(UnparseOp::Jump(dst)) = self.unparse_ops.get_mut(j_pc as usize) {
                        *dst = after_choice;
                    }
                }
                if let Some(tbl) = self.unparse_choice_tables.get_mut(usize::from(table_idx)) {
                    tbl.entries = entries.into_boxed_slice();
                }
                Some(())
            }
            SemanticTermKind::GroupRef(gr) => {
                if !gr.is_transparent || gr.chain_is_hidden {
                    return None;
                }
                self.emit_unparse_term(gr.ultimate_target, next_depth, false)
            }
        }
    }
}

/// Internal classification of element repetition shape for bytecode loop emission.
enum OccLoopShape {
    /// Strictly single-occurrence scalar (`1..1`).
    Single,
    /// Compile-time constant occurrence count.
    Fixed(usize),
    /// Dynamic `occursCount` expression.
    Expr,
    /// Speculative `testPattern="."` complex loop.
    DotPattern,
}

impl LinearBytecodePlan {
    /// Looks up precomputed `(slab_bytes, wire_bytes)` for a simple element `term_id`.
    #[inline]
    #[must_use]
    pub fn simple_term_byte_sizes(&self, term_id: NodeId) -> Option<(usize, usize)> {
        let idx = self
            .simple_byte_sizes
            .binary_search_by_key(&term_id, |(id, _, _)| *id)
            .ok()?;
        self.simple_byte_sizes
            .get(idx)
            .map(|(_, slab, wire)| (*slab as usize, *wire as usize))
    }

    /// Looks up precomputed loop-count metadata for `term_id`.
    #[inline]
    #[must_use]
    pub fn loop_expr_spec(&self, term_id: NodeId) -> Option<&BytecodeLoopExprSpec> {
        let idx = self
            .loop_expr_specs
            .binary_search_by_key(&term_id, |s| s.term_id)
            .ok()?;
        self.loop_expr_specs.get(idx)
    }

    /// Compiles a single attempt (`allow_hybrid = false` for pure bytecode, `true` for hybrid).
    fn try_compile_with_mode(
        schema: &SemanticSchema,
        pure_parse: bool,
        pure_unparse: bool,
        allow_hybrid: bool,
    ) -> Option<Self> {
        let root_id = schema.root_element_id();
        let root_term = schema.semantic_term(root_id)?;
        // Hybrid mode requires a statement-free scalar root complex element with implicit/fixed framing.
        if allow_hybrid {
            let SemanticTermKind::ComplexElement {
                occurrence,
                child_id,
                ..
            } = &root_term.kind
            else {
                return None;
            };
            if !occurrence.is_scalar
                || root_term.stmt_flags.has_any()
                || !matches!(
                    schema.semantic_term(*child_id).map(|t| &t.kind),
                    Some(SemanticTermKind::Sequence(seq))
                        if seq.kind == SequenceKind::Ordered && seq.separator.is_none()
                )
            {
                return None;
            }
        }

        let mut compiler = BytecodeCompiler {
            schema,
            parse_ops: Vec::new(),
            unparse_ops: Vec::new(),
            qnames: Vec::new(),
            fixed_seq_name_ids: Vec::new(),
            fixed_seq_name_map: Vec::new(),
            lookahead_tables: Vec::new(),
            unparse_choice_tables: Vec::new(),
            has_general_calls: false,
            has_direct_member: false,
            allow_hybrid,
            visiting: Vec::new(),
            frame_depth: 0,
            loop_depth: 0,
            pou_depth: 0,
            assume_direct_eligible: pure_parse,
        };

        let parse_ok = {
            let ok = compiler.emit_parse_term(root_id, 0, false).is_some();
            if ok {
                compiler.parse_ops.push(ParseOp::Halt);
            } else {
                compiler.parse_ops.clear();
                compiler.lookahead_tables.clear();
            }
            ok
        };

        let unparse_ok = {
            compiler.visiting.clear();
            compiler.frame_depth = 0;
            compiler.loop_depth = 0;
            compiler.pou_depth = 0;
            compiler.assume_direct_eligible = pure_unparse;
            let ok = compiler.emit_unparse_term(root_id, 0, false).is_some();
            if ok {
                compiler.unparse_ops.push(UnparseOp::Halt);
            } else {
                compiler.unparse_ops.clear();
                compiler.unparse_choice_tables.clear();
            }
            ok
        };

        // Do not keep a hybrid plan that has zero direct-eligible members (all CallGeneral).
        if (!parse_ok && !unparse_ok) || (allow_hybrid && !compiler.has_direct_member) {
            return None;
        }

        let has_pous = compiler
            .parse_ops
            .iter()
            .any(|op| matches!(op, ParseOp::PushPoU { .. }));

        // Build 16-byte fused aligned-op slices 1:1 with `fixed_seq_name_ids` so hot loops
        // never zip two arrays or recompute `byte_len * repeat_count`.
        let mut fixed_seq_fused_ops: Vec<Box<[FusedAlignedOp]>> =
            Vec::with_capacity(compiler.fixed_seq_name_ids.len());
        for (tbl_idx, name_ids) in compiler.fixed_seq_name_ids.iter().enumerate() {
            let seq_term_id = compiler
                .fixed_seq_name_map
                .iter()
                .find(|(_, idx)| usize::from(*idx) == tbl_idx)
                .map(|(id, _)| *id);
            let fused = seq_term_id
                .and_then(|id| schema.semantic_term(id))
                .and_then(|t| match &t.kind {
                    SemanticTermKind::Sequence(seq) => seq.fixed_binary.as_ref(),
                    _ => None,
                })
                .filter(|fb| !fb.aligned_ops.is_empty() && fb.aligned_ops.len() == name_ids.len())
                .map(|fb| {
                    fb.aligned_ops
                        .iter()
                        .zip(name_ids.iter())
                        .map(|(aop, &name_id)| FusedAlignedOp {
                            name_id,
                            step_bytes: u32::from(aop.byte_len)
                                .saturating_mul(u32::from(aop.repeat_count)),
                            byte_len: aop.byte_len,
                            repeat_count: aop.repeat_count,
                            op: aop.op,
                        })
                        .collect::<Vec<_>>()
                        .into_boxed_slice()
                })
                .unwrap_or_else(|| Box::from([]));
            fixed_seq_fused_ops.push(fused);
        }

        // Conservative sound upper bounds on simultaneous frame and loop nesting depths.
        let mut max_parse_frame_depth: u8 = 0;
        let mut max_parse_loop_depth: u8 = 0;
        for op in &compiler.parse_ops {
            match op {
                ParseOp::EnterComplex { .. } => {
                    max_parse_frame_depth = max_parse_frame_depth.saturating_add(1);
                }
                ParseOp::LoopFixedBegin { .. }
                | ParseOp::LoopExprBegin { .. }
                | ParseOp::LoopDotPatternBegin { .. } => {
                    max_parse_loop_depth = max_parse_loop_depth.saturating_add(1);
                }
                _ => {}
            }
        }
        let mut max_unparse_frame_depth: u8 = 0;
        let mut max_unparse_loop_depth: u8 = 0;
        for op in &compiler.unparse_ops {
            match op {
                UnparseOp::EnterComplex { .. } => {
                    max_unparse_frame_depth = max_unparse_frame_depth.saturating_add(1);
                }
                UnparseOp::LoopFixedBegin { .. } | UnparseOp::LoopArenaCountBegin { .. } => {
                    max_unparse_loop_depth = max_unparse_loop_depth.saturating_add(1);
                }
                _ => {}
            }
        }

        // Detect trivial single-root fixed-binary schemas eligible to bypass the VM prologue.
        let direct_fixed_root =
            if !has_pous && !compiler.has_general_calls && parse_ok && unparse_ok {
                match (
                    compiler.parse_ops.as_slice(),
                    compiler.unparse_ops.as_slice(),
                ) {
                    (
                        [ParseOp::EnterComplex {
                            term_id: p_root_id,
                            qname_idx: p_rq,
                            align_bits: p_align,
                            leading_skip_bits: 0,
                            initiator: None,
                            bit_order: p_bo,
                            expected_bits: None,
                        }, ParseOp::RunFixedBinarySeq {
                            seq_term_id: p_seq,
                            name_table_idx: p_tbl,
                        }, ParseOp::ExitComplex {
                            qname_idx: p_eq,
                            trailing_skip_bits: 0,
                        }, ParseOp::Halt],
                        [UnparseOp::EnterComplex {
                            term_id: u_root_id,
                            qname_idx: u_rq,
                            align_bits: u_align,
                            leading_skip_bits: 0,
                            initiator: None,
                            bit_order: u_bo,
                            expected_bits: None,
                            ..
                        }, UnparseOp::RunFixedBinarySeq {
                            seq_term_id: u_seq,
                            name_table_idx: u_tbl,
                            ..
                        }, UnparseOp::ExitComplex {
                            qname_idx: u_eq,
                            trailing_skip_bits: 0,
                            ..
                        }, UnparseOp::Halt],
                    ) if p_rq == p_eq
                        && u_rq == u_eq
                        && p_root_id == u_root_id
                        && p_rq == u_rq
                        && p_seq == u_seq
                        && p_tbl == u_tbl
                        && p_align == u_align
                        && p_bo == u_bo =>
                    {
                        Some(DirectFixedRootPlan {
                            root_term_id: *p_root_id,
                            root_qname_idx: *p_rq,
                            seq_term_id: *p_seq,
                            name_table_idx: *p_tbl,
                            align_bits: *p_align,
                            bit_order: *p_bo,
                        })
                    }
                    _ => None,
                }
            } else {
                None
            };

        let qnames_arc: Arc<[QName]> = Arc::from(compiler.qnames);
        // Precompute self-contained `loop_expr_specs` and `simple_byte_sizes` tables so
        // `dfdl-jit` and bytecode VMs avoid re-walking `SemanticTerm` / `ExprPlan`.
        let mut loop_expr_specs: Vec<BytecodeLoopExprSpec> = Vec::new();
        let mut simple_byte_sizes: Vec<(NodeId, u32, u32)> = Vec::new();
        for op in &compiler.parse_ops {
            match *op {
                ParseOp::LoopExprBegin { term_id, .. } => {
                    if !loop_expr_specs.iter().any(|s| s.term_id == term_id) {
                        if let Some(term) = schema.semantic_term(term_id) {
                            if let Some(occ) = term.occurrence() {
                                let sib_q = schema
                                    .expr_plan(term_id)
                                    .and_then(|ep| ep.occurs_count_expr)
                                    .and_then(|eid| schema.expr_entry(eid))
                                    .and_then(|e| match e.bound_op.as_ref()? {
                                        BoundExprOp::Bytecode(prog) if prog.ops.len() == 1 => {
                                            match prog.ops.first().copied() {
                                                Some(super::expr_plan::ExprOp::LoadRelPath {
                                                    up: 1,
                                                    name_start,
                                                    step_count: 1,
                                                }) => {
                                                    let name = prog
                                                        .names
                                                        .get(usize::from(name_start))?
                                                        .as_ref();
                                                    qnames_arc
                                                        .iter()
                                                        .position(|q| q.local_name == name)
                                                        .and_then(|i| u32::try_from(i).ok())
                                                }
                                                _ => None,
                                            }
                                        }
                                        _ => None,
                                    });
                                let ovc_q = schema
                                    .expr_plan(term_id)
                                    .and_then(|ep| ep.ovc_expr)
                                    .and_then(|eid| schema.expr_entry(eid))
                                    .and_then(|e| match e.bound_op.as_ref()? {
                                        BoundExprOp::Bytecode(prog) if prog.ops.len() == 1 => {
                                            match prog.ops.first().copied() {
                                                Some(super::expr_plan::ExprOp::CountRelPath {
                                                    up: 1,
                                                    name_start,
                                                    step_count: 1,
                                                }) => {
                                                    let name = prog
                                                        .names
                                                        .get(usize::from(name_start))?
                                                        .as_ref();
                                                    qnames_arc
                                                        .iter()
                                                        .position(|q| q.local_name == name)
                                                        .and_then(|i| u32::try_from(i).ok())
                                                }
                                                _ => None,
                                            }
                                        }
                                        _ => None,
                                    });
                                loop_expr_specs.push(BytecodeLoopExprSpec {
                                    term_id,
                                    min_occurs: occ.min_occurs,
                                    max_occurs: occ.max_occurs,
                                    occurs_count_kind: occ.occurs_count_kind,
                                    sibling_count_qname_idx: sib_q,
                                    ovc_count_sibling_qname_idx: ovc_q,
                                });
                            }
                        }
                    }
                }
                ParseOp::ParseSimpleElement { term_id, .. }
                    if !simple_byte_sizes.iter().any(|(id, _, _)| *id == term_id) =>
                {
                    if let Some(term) = schema.semantic_term(term_id) {
                        let (slab, wire) = match &term.kind {
                            SemanticTermKind::SimpleElement { codec, .. } => match codec {
                                PhysicalCodecPlan::BinaryStandardInt {
                                    implicit_bits,
                                    explicit_bits,
                                    ..
                                } => {
                                    let bits = explicit_bits.unwrap_or(usize::from(*implicit_bits));
                                    (0u32, bits.div_ceil(8) as u32)
                                }
                                PhysicalCodecPlan::BinaryFloat { is_double, .. } => {
                                    (0u32, if *is_double { 8 } else { 4 })
                                }
                                PhysicalCodecPlan::BinaryBoolean { explicit_bits, .. } => {
                                    (0u32, explicit_bits.unwrap_or(32).div_ceil(8) as u32)
                                }
                                PhysicalCodecPlan::TextString {
                                    fixed_bit_length: Some(bits),
                                    ..
                                } => {
                                    let b = bits.div_ceil(8) as u32;
                                    (b, b)
                                }
                                PhysicalCodecPlan::BinaryCalendar {
                                    rep: crate::types::BinaryCalendarRep::Bcd,
                                    ..
                                } => {
                                    let b = term
                                        .calendar_plan(schema)
                                        .and_then(|c| c.bcd_layout.as_ref())
                                        .map_or(3u32, |l| u32::from(l.byte_len));
                                    (0u32, b)
                                }
                                _ => (0u32, 8u32),
                            },
                            _ => (0u32, 8u32),
                        };
                        simple_byte_sizes.push((term_id, slab, wire));
                    }
                }
                _ => {}
            }
        }
        loop_expr_specs.sort_by_key(|s| s.term_id);
        simple_byte_sizes.sort_by_key(|(id, _, _)| *id);

        Some(Self {
            parse_ops: compiler.parse_ops.into_boxed_slice(),
            unparse_ops: compiler.unparse_ops.into_boxed_slice(),
            qnames: qnames_arc,
            fixed_seq_name_ids: compiler.fixed_seq_name_ids.into_boxed_slice(),
            fixed_seq_fused_ops: fixed_seq_fused_ops.into_boxed_slice(),
            lookahead_tables: compiler.lookahead_tables.into_boxed_slice(),
            unparse_choice_tables: compiler.unparse_choice_tables.into_boxed_slice(),
            loop_expr_specs: loop_expr_specs.into_boxed_slice(),
            simple_byte_sizes: simple_byte_sizes.into_boxed_slice(),
            direct_fixed_root,
            max_parse_frame_depth,
            max_parse_loop_depth,
            max_unparse_frame_depth,
            max_unparse_loop_depth,
            has_general_calls: compiler.has_general_calls,
            has_pous,
            parse_eligible: parse_ok,
            unparse_eligible: unparse_ok,
        })
    }

    /// Attempts to compile a pure or hybrid `LinearBytecodePlan` from a finalized `SemanticSchema`.
    ///
    /// First attempts pure bytecode (covering fixed binary, lookAhead choice, delimited text
    /// sequences, `inputValueCalc`, dynamic explicit-length strings, and speculative PoU choice);
    /// falls back to hybrid `CallGeneral` when pure compilation fails and global hazards are absent.
    #[must_use]
    pub fn try_compile(schema: &SemanticSchema) -> Option<Self> {
        let caps = schema.capabilities();
        let pure_parse = caps.supports_direct_arena_parse();
        let pure_unparse = caps.supports_direct_arena_unparse();

        // Schema-wide hazards (hidden groups, length fns, runtime vars, dynamic enc/bo)
        // disqualify both extended pure bytecode and hybrid `CallGeneral`.
        let safe_global = !caps.has_hidden_groups()
            && !caps.has_length_fn_exprs()
            && !schema.has_runtime_variables()
            && !caps.has_dynamic_bo_enc_or_unsignaled_utf();

        if !pure_parse && !pure_unparse && !safe_global {
            return None;
        }

        if let Some(plan) = Self::try_compile_with_mode(schema, pure_parse, pure_unparse, false) {
            return Some(plan);
        }
        if safe_global {
            return Self::try_compile_with_mode(schema, pure_parse, pure_unparse, true);
        }
        None
    }
}

/// Resolves a static 7-bit ASCII initiator byte slice on `term_id` (empty slice if `DelimiterKind::None`).
///
/// Returns `None` when the initiator is dynamic, case-insensitive, uses dynamic encoding,
/// or is not a single non-empty ASCII literal (`CompiledStaticDelimiter::is_single_ascii_literal`).
#[must_use]
pub fn static_ascii_initiator_bytes(schema: &SemanticSchema, term_id: NodeId) -> Option<&[u8]> {
    let term = schema.semantic_term(term_id)?;
    match term.framing.initiator {
        DelimiterKind::None => Some(&[]),
        DelimiterKind::Static(id) => {
            if term.framing.ignore_case || term.framing.has_dynamic_encoding {
                return None;
            }
            let enc = schema.encoding(term.framing.encoding_id);
            if !matches!(enc, EncodingKind::Ascii | EncodingKind::Utf8) {
                return None;
            }
            schema.static_delim(id)?.static_ascii_literal_bytes()
        }
        DelimiterKind::Dynamic => None,
    }
}

/// Classifies a standalone byte-aligned `SimpleElement` term into a `(AlignedScalarOp, byte_len)` pair.
///
/// Shared canonical lowering helper used by native backends (e.g., `dfdl-jit` `JitLinearCodec`)
/// so standalone elements reuse the exact same classification rules as `FixedBinarySequencePlan`,
/// including inspecting pre-compiled `CalendarPlan::bcd_layout` slots instead of raw pattern strings.
#[must_use]
pub fn classify_aligned_simple_term(
    schema: &SemanticSchema,
    term_id: NodeId,
) -> Option<(super::sequence::AlignedScalarOp, u16)> {
    use super::calendar::BcdFieldKind;
    use super::sequence::AlignedScalarOp;
    use crate::types::{BinaryBooleanRep, BinaryCalendarRep, TextJustification};
    use dfdl_core::io::traits::ByteOrder;

    let term = schema.semantic_term(term_id)?;
    let SemanticTermKind::SimpleElement {
        simple_type,
        codec,
        is_nillable,
        ..
    } = &term.kind
    else {
        return None;
    };
    if *is_nillable
        || term.framing.leading_skip_bits != 0
        || term.framing.trailing_skip_bits != 0
        || term.framing.bit_order != BitOrder::MostSignificantBitFirst
        || !term.framing.initiator.is_none()
        || !term.framing.terminator.is_none()
        || !term.framing.separator.is_none()
        || term.framing.escape_scheme_id.is_some()
        || term.framing.has_escape_scheme
    {
        return None;
    }
    match codec {
        PhysicalCodecPlan::BinaryStandardInt {
            implicit_bits,
            explicit_bits,
            byte_order: RuntimeValue::Static(bo),
            bit_order: BitOrder::MostSignificantBitFirst,
            ..
        } => {
            let bits = explicit_bits.unwrap_or(usize::from(*implicit_bits));
            let be = *bo == ByteOrder::BigEndian;
            let op = match (*simple_type, bits, be) {
                (DfdlSimpleType::UnsignedByte, 8, _) => AlignedScalarOp::U8,
                (DfdlSimpleType::Byte, 8, _) => AlignedScalarOp::I8,
                (DfdlSimpleType::UnsignedShort, 16, true) => AlignedScalarOp::U16Be,
                (DfdlSimpleType::UnsignedShort, 16, false) => AlignedScalarOp::U16Le,
                (DfdlSimpleType::Short, 16, true) => AlignedScalarOp::I16Be,
                (DfdlSimpleType::Short, 16, false) => AlignedScalarOp::I16Le,
                (DfdlSimpleType::UnsignedInt, 32, true) => AlignedScalarOp::U32Be,
                (DfdlSimpleType::UnsignedInt, 32, false) => AlignedScalarOp::U32Le,
                (DfdlSimpleType::Int, 32, true) => AlignedScalarOp::I32Be,
                (DfdlSimpleType::Int, 32, false) => AlignedScalarOp::I32Le,
                (DfdlSimpleType::UnsignedLong, 64, true) => AlignedScalarOp::U64Be,
                (DfdlSimpleType::UnsignedLong, 64, false) => AlignedScalarOp::U64Le,
                (DfdlSimpleType::Long, 64, true) => AlignedScalarOp::I64Be,
                (DfdlSimpleType::Long, 64, false) => AlignedScalarOp::I64Le,
                _ => return None,
            };
            Some((op, (bits / 8) as u16))
        }
        PhysicalCodecPlan::BinaryFloat {
            is_double,
            byte_order: RuntimeValue::Static(bo),
            bit_order: BitOrder::MostSignificantBitFirst,
            ..
        } => {
            let be = *bo == ByteOrder::BigEndian;
            let (op, blen) = match (*is_double, be) {
                (false, true) => (AlignedScalarOp::F32Be, 4),
                (false, false) => (AlignedScalarOp::F32Le, 4),
                (true, true) => (AlignedScalarOp::F64Be, 8),
                (true, false) => (AlignedScalarOp::F64Le, 8),
            };
            Some((op, blen))
        }
        PhysicalCodecPlan::BinaryBoolean {
            true_rep,
            false_rep,
            explicit_bits: Some(8),
            byte_order: RuntimeValue::Static(_),
            bit_order: BitOrder::MostSignificantBitFirst,
            ..
        } => {
            let (BinaryBooleanRep::Value(t), BinaryBooleanRep::Value(f)) = (*true_rep, *false_rep)
            else {
                return None;
            };
            Some((
                AlignedScalarOp::BoolU8 {
                    true_rep: u8::try_from(t).ok()?,
                    false_rep: u8::try_from(f).ok()?,
                },
                1,
            ))
        }
        PhysicalCodecPlan::TextString {
            encoding: RuntimeValue::Static(EncodingKind::Ascii),
            fixed_bit_length: Some(bits),
            ..
        } if bits % 8 == 0 && *bits >= 8 => {
            let blen = u16::try_from(bits / 8).ok()?;
            let replace_invalid = !term.framing.encoding_error_policy_error;
            let trim_on = term.framing.text_trim_kind != TextTrimKind::None;
            let pad_on = term.framing.text_pad_kind != TextPadKind::None;
            if !trim_on && !pad_on {
                return Some((AlignedScalarOp::AsciiPlain { replace_invalid }, blen));
            }
            // `text_format == None` means all fields match `TextFormatPlan::default()`
            // (`justification = Left`, `text_pad_char = " "`).
            let pad_b = if let Some(tf) = term.text_format(schema) {
                if !matches!(
                    tf.text_string_justification,
                    TextJustification::Left | TextJustification::None
                ) {
                    return None;
                }
                tf.text_pad_char
                    .as_bytes()
                    .first()
                    .copied()
                    .filter(|b| b.is_ascii() && tf.text_pad_char.len() == 1)?
            } else {
                b' '
            };
            match (trim_on, pad_on) {
                (true, true) => Some((
                    AlignedScalarOp::AsciiTrimRight {
                        trim_pad: pad_b,
                        pad: pad_b,
                        replace_invalid,
                    },
                    blen,
                )),
                (false, true) => Some((
                    AlignedScalarOp::AsciiPadRight {
                        pad: pad_b,
                        replace_invalid,
                    },
                    blen,
                )),
                (true, false) => Some((
                    AlignedScalarOp::AsciiTrimOnly {
                        trim_pad: pad_b,
                        replace_invalid,
                    },
                    blen,
                )),
                (false, false) => Some((AlignedScalarOp::AsciiPlain { replace_invalid }, blen)),
            }
        }
        PhysicalCodecPlan::BinaryCalendar {
            rep: BinaryCalendarRep::Bcd,
            ..
        } => {
            let layout = term.calendar_plan(schema)?.bcd_layout.as_ref()?;
            if layout.simple_type != DfdlSimpleType::Time
                || layout.byte_len != 3
                || layout.slot_count != 3
            {
                return None;
            }
            let [s0, s1, s2, ..] = layout.slots;
            let hour12 = match s0.kind {
                BcdFieldKind::Hour24 if s0.nibble_offset == 0 && s0.nibble_len == 2 => false,
                BcdFieldKind::Hour12 if s0.nibble_offset == 0 && s0.nibble_len == 2 => true,
                _ => return None,
            };
            if s1.kind == BcdFieldKind::Minute
                && s1.nibble_offset == 2
                && s1.nibble_len == 2
                && s2.kind == BcdFieldKind::Second
                && s2.nibble_offset == 4
                && s2.nibble_len == 2
            {
                Some((AlignedScalarOp::BcdTimeHms { hour12 }, 3))
            } else {
                None
            }
        }
        _ => None,
    }
}
