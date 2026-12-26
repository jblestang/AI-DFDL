//! Cranelift JIT compiler for `LinearBytecodePlan` and `FusedAlignedOp` (`JitLinearCodec`).
//!
//! Compiles eligible `LinearBytecodePlan` parse and unparse instruction tapes directly into
//! native machine code that reads and writes `dfdl_core::infoset::InfosetArena`'s `#[repr(C)]`
//! [`ArenaNode`] slice and byte slab without an intermediate record buffer or VM dispatch loop.
//!
//! # Architecture & Safety Contract
//!
//! - All `unsafe` code is strictly isolated inside this module; `dfdl-infoset`, `dfdl-parser`,
//!   and `dfdl-unparser` remain 100% `#![forbid(unsafe_code)]`.
//! - Compile-time `size_of!` and `offset_of!` assertions lock every emitted Cranelift load/store
//!   displacement against `#[repr(C)]` `ArenaNode`, `ArenaElementState`, `ArenaValue`,
//!   `ArenaBytesSpan`, and `BinaryTime`.
//! - Both compiled entry points fail closed with negative sentinel return codes (`-1` for
//!   bailout/fallback to the bytecode VM, `-2` for insufficient buffer capacity), ensuring
//!   canonical `DFDLError` reporting and 100% semantic parity with `ParserEngine` /
//!   `UnparserEngine` on unsupported branches, non-ASCII text, invalid BCD, or truncated input.

use alloc::sync::Arc;
use std::collections::BTreeMap;

use cranelift::codegen::ir::{BlockArg, StackSlot, StackSlotData, StackSlotKind};
use cranelift::prelude::*;
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module};

use dfdl_core::error::DFDLResult;
use dfdl_core::infoset::{
    ArenaBytesSpan, ArenaElementState, ArenaNode, ArenaNodeId, ArenaValue, BinaryTime,
    InfosetArena, ARENA_CONTIGUOUS_FLAG_MASK, TZ_NONE_SENTINEL,
};
use dfdl_core::io::bitstream::BitWriter;
use dfdl_core::io::sink::VecByteSink;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::types::QName;
use dfdl_sir::semantic::bytecode::{
    classify_aligned_simple_term, static_ascii_initiator_bytes, DirectFixedRootPlan,
    FusedAlignedOp, LinearBytecodePlan, ParseOp, UnparseOp, MAX_BYTECODE_VM_FRAMES,
    MAX_BYTECODE_VM_LOOPS,
};
use dfdl_sir::semantic::codec::PhysicalCodecPlan;
use dfdl_sir::semantic::expr_plan::{BoundExprOp, ExprId, ExprOp};
use dfdl_sir::semantic::sequence::AlignedScalarOp;
use dfdl_sir::semantic::{SemanticSchema, SemanticTerm, SemanticTermKind};
use dfdl_sir::types::{BinaryCalendarRep, NodeId};

use crate::compiler::{unaligned_mem_flags, OwnedJitMemory};
use crate::error::{JitError, JitResult};

// ---------------------------------------------------------------------------
// Locked `#[repr(C)]` ArenaNode ABI constants
// ---------------------------------------------------------------------------

/// Byte stride of one `#[repr(C)]` [`ArenaNode`].
const NODE_SIZE: i32 = 56;
/// Byte offset of `ArenaElementState` discriminant (`0=Value, 1=Empty, 2=Nil, 3=NoValue, 4=Absent`).
const OFF_STATE_TAG: i32 = 0;
/// Byte offset of `ArenaValue` discriminant inside `ArenaElementState::Value`.
const OFF_VAL_TAG: i32 = 8;
/// Byte offset of `ArenaValue` payload inside `ArenaElementState::Value`.
const OFF_VAL_PAYLOAD: i32 = 16;
/// Byte offset of `ArenaBytesSpan::len` inside `ArenaElementState::Value(String/HexBinary)`.
const OFF_VAL_SPAN_LEN: i32 = 20;
/// Byte offset of `ArenaNode::parent`.
const OFF_PARENT: i32 = 32;
/// Byte offset of `ArenaNode::first_child`.
const OFF_FIRST_CHILD: i32 = 36;
/// Byte offset of `ArenaNode::last_child`.
const OFF_LAST_CHILD: i32 = 40;
/// Byte offset of `ArenaNode::next_sibling`.
const OFF_NEXT_SIBLING: i32 = 44;
/// Byte offset of `ArenaNode::child_count`.
const OFF_CHILD_COUNT: i32 = 48;
/// Byte offset of `ArenaNode::name_and_flags`.
const OFF_NAME_AND_FLAGS: i32 = 52;

// Byte offsets inside `BinaryTime` relative to `OFF_VAL_PAYLOAD`.
const OFF_TIME_NANOS: i32 = 16;
const OFF_TIME_TZ: i32 = 20;
const OFF_TIME_HOUR: i32 = 22;
const OFF_TIME_MINUTE: i32 = 23;
const OFF_TIME_SECOND: i32 = 24;
const OFF_TIME_FRAC_DIGITS: i32 = 25;

// Locked `ArenaElementState` tags.
const STATE_VALUE: i64 = 0;
const STATE_NO_VALUE: i64 = 3;

// Locked `ArenaValue` tags.
const VAL_STRING: i64 = 0;
const VAL_INT: i64 = 1;
const VAL_LONG: i64 = 2;
const VAL_SHORT: i64 = 3;
const VAL_BYTE: i64 = 4;
const VAL_ULONG: i64 = 5;
const VAL_UINT: i64 = 6;
const VAL_USHORT: i64 = 7;
const VAL_UBYTE: i64 = 8;
const VAL_BOOL: i64 = 9;
const VAL_FLOAT: i64 = 10;
const VAL_DOUBLE: i64 = 11;
const VAL_TIME: i64 = 15;

// Compile-time ABI assertions guaranteeing JIT displacements never drift from Rust layouts.
const _: () = assert!(core::mem::size_of::<ArenaNode>() == NODE_SIZE as usize);
const _: () = assert!(core::mem::size_of::<ArenaElementState>() == 32);
const _: () = assert!(core::mem::size_of::<ArenaValue>() == 24);
const _: () = assert!(core::mem::size_of::<ArenaBytesSpan>() == 8);
const _: () = assert!(core::mem::size_of::<BinaryTime>() == 12);
const _: () = assert!(core::mem::offset_of!(ArenaNode, state) == OFF_STATE_TAG as usize);
const _: () = assert!(core::mem::offset_of!(ArenaNode, parent) == OFF_PARENT as usize);
const _: () = assert!(core::mem::offset_of!(ArenaNode, first_child) == OFF_FIRST_CHILD as usize);
const _: () = assert!(core::mem::offset_of!(ArenaNode, last_child) == OFF_LAST_CHILD as usize);
const _: () = assert!(core::mem::offset_of!(ArenaNode, next_sibling) == OFF_NEXT_SIBLING as usize);
const _: () = assert!(core::mem::offset_of!(ArenaNode, child_count) == OFF_CHILD_COUNT as usize);
const _: () =
    assert!(core::mem::offset_of!(ArenaNode, name_and_flags) == OFF_NAME_AND_FLAGS as usize);
const _: () = assert!(core::mem::offset_of!(BinaryTime, nanos) == 0);
const _: () = assert!(core::mem::offset_of!(BinaryTime, tz) == 4);
const _: () = assert!(core::mem::offset_of!(BinaryTime, hour) == 6);
const _: () = assert!(core::mem::offset_of!(BinaryTime, minute) == 7);
const _: () = assert!(core::mem::offset_of!(BinaryTime, second) == 8);
const _: () = assert!(core::mem::offset_of!(BinaryTime, frac_digits) == 9);

/// Output metadata populated by native JIT parse functions on return code `0`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct JitParseOut {
    /// Number of initialized [`ArenaNode`] entries written into `nodes_ptr`.
    pub written_nodes: usize,
    /// Number of initialized slab bytes written into `bytes_ptr`.
    pub written_bytes: usize,
    /// Exact number of wire bytes consumed from `src_ptr`.
    pub consumed_bytes: usize,
    /// 0-based root [`ArenaNodeId`] written into `nodes_ptr`.
    pub root_idx: u32,
}

// Output struct offsets locked for Cranelift stores.
const OUT_WRITTEN_NODES: i32 = 0;
const OUT_WRITTEN_BYTES: i32 = 8;
const OUT_CONSUMED_BYTES: i32 = 16;
const OUT_ROOT_IDX: i32 = 24;
const _: () =
    assert!(core::mem::offset_of!(JitParseOut, written_nodes) == OUT_WRITTEN_NODES as usize);
const _: () =
    assert!(core::mem::offset_of!(JitParseOut, written_bytes) == OUT_WRITTEN_BYTES as usize);
const _: () =
    assert!(core::mem::offset_of!(JitParseOut, consumed_bytes) == OUT_CONSUMED_BYTES as usize);
const _: () = assert!(core::mem::offset_of!(JitParseOut, root_idx) == OUT_ROOT_IDX as usize);

/// Native C-ABI signature for JIT-compiled `LinearBytecodePlan` parsers.
type JitLinearParseFn = unsafe extern "C" fn(
    src_ptr: *const u8,
    src_len: usize,
    nodes_ptr: *mut ArenaNode,
    nodes_cap: usize,
    bytes_ptr: *mut u8,
    bytes_cap: usize,
    out_ptr: *mut JitParseOut,
) -> i64;

/// Native C-ABI signature for JIT-compiled `LinearBytecodePlan` unparsers.
type JitLinearUnparseFn = unsafe extern "C" fn(
    nodes_ptr: *const ArenaNode,
    nodes_len: usize,
    bytes_ptr: *const u8,
    bytes_len: usize,
    root_idx: u32,
    out_ptr: *mut u8,
    out_cap: usize,
) -> i64;

/// Conservative buffer-sizing metadata computed once during JIT compilation.
#[derive(Debug, Clone, Copy)]
struct SizeEstimate {
    /// Fixed node count outside repeating loops.
    base_nodes: usize,
    /// Fixed slab byte count outside repeating loops.
    base_bytes: usize,
    /// Minimum wire bytes consumed per loop iteration (0 when no unbounded/repeating loop exists).
    min_iter_wire_bytes: usize,
    /// Maximum node count added per repeating loop iteration.
    per_iter_max_nodes: usize,
    /// Maximum slab bytes added per repeating loop iteration.
    per_iter_max_bytes: usize,
    /// Base wire bytes emitted on unparse outside repeating loops.
    base_unparse_wire: usize,
    /// Maximum wire bytes emitted per root child on unparse.
    per_child_max_wire: usize,
}

/// Compiled native Cranelift parse + unparse codec derived from a [`LinearBytecodePlan`].
///
/// Owns its executable JIT pages via [`OwnedJitMemory`] (reclaimed deterministically on `Drop`)
/// and holds the schema's shared `Arc<[QName]>` pool so [`Self::parse_into_arena`] and
/// [`Self::unparse_arena`] bind names with zero atomic reference churn per field.
pub struct JitLinearCodec {
    /// Owned Cranelift JIT module keeping RX pages alive until drop.
    _memory: OwnedJitMemory,
    /// Native parse entry point targeting `#[repr(C)] ArenaNode` + slab slices.
    parse_fn: JitLinearParseFn,
    /// Native unparse entry point reading `#[repr(C)] ArenaNode` + slab slices.
    unparse_fn: JitLinearUnparseFn,
    /// Shared interned QName table matching `LinearBytecodePlan::qnames`.
    qnames: Arc<[QName]>,
    /// Conservative buffer sizing hints derived from the compiled bytecode tape.
    sizes: SizeEstimate,
    /// Raw emitted AArch64 / x86_64 machine code for the parse function.
    parse_code: Vec<u8>,
    /// Raw emitted AArch64 / x86_64 machine code for the unparse function.
    unparse_code: Vec<u8>,
}

// SAFETY: `OwnedJitMemory` has no `&self` accessors to `JITModule`, and compiled functions
// operate exclusively on caller-supplied slices without shared mutable global state.
unsafe impl Send for JitLinearCodec {}
unsafe impl Sync for JitLinearCodec {}

// Note: `alloc::sync::Arc` alias imported via `std::sync::Arc` compatibility under `std`.
extern crate alloc;

/// Verifies host `usize` width matches the JIT pointer type before building IR.
fn ensure_ptr_width_parity(ptr_type: Type) -> JitResult<()> {
    if usize::BITS != ptr_type.bits() {
        return Err(JitError::CompilationFailed(format!(
            "host usize width ({}) does not match JIT pointer width ({})",
            usize::BITS,
            ptr_type.bits()
        )));
    }
    if usize::BITS != 64 {
        return Err(JitError::CompilationFailed(
            "JitLinearCodec currently requires a 64-bit host target".to_string(),
        ));
    }
    Ok(())
}

/// Builds a Cranelift `JITModule` tuned for native execution speed on the host ISA.
fn create_jit_module() -> JitResult<JITModule> {
    let mut flag_builder = settings::builder();
    flag_builder
        .set("use_colocated_libcalls", "false")
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;
    flag_builder
        .set("is_pic", "false")
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;
    flag_builder
        .set("opt_level", "speed")
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;
    let isa_builder =
        cranelift_native::builder().map_err(|e| JitError::CompilationFailed(e.to_string()))?;
    let isa = isa_builder
        .finish(settings::Flags::new(flag_builder))
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;
    let builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    Ok(JITModule::new(builder))
}

/// Returns the C-ABI signature for [`JitLinearParseFn`].
fn build_parse_signature(
    ptr_type: Type,
    call_conv: cranelift::codegen::isa::CallConv,
) -> Signature {
    let mut sig = Signature::new(call_conv);
    for _ in 0..7 {
        sig.params.push(AbiParam::new(ptr_type));
    }
    sig.returns.push(AbiParam::new(types::I64));
    sig
}

/// Returns the C-ABI signature for [`JitLinearUnparseFn`].
fn build_unparse_signature(
    ptr_type: Type,
    call_conv: cranelift::codegen::isa::CallConv,
) -> Signature {
    let mut sig = Signature::new(call_conv);
    for _ in 0..4 {
        sig.params.push(AbiParam::new(ptr_type));
    }
    sig.params.push(AbiParam::new(types::I32));
    sig.params.push(AbiParam::new(ptr_type));
    sig.params.push(AbiParam::new(ptr_type));
    sig.returns.push(AbiParam::new(types::I64));
    sig
}

/// Packs `(name_id, flags)` into `ArenaNode::name_and_flags`.
#[inline]
const fn pack_name_flags(name_id: u32, flags: u32) -> i64 {
    ((name_id & 0x00FF_FFFF) | flags) as i64
}

/// Computes exact or conservative node, slab-byte, and unparse-wire size estimates from `plan`.
fn estimate_plan_sizes(schema: &SemanticSchema, plan: &LinearBytecodePlan) -> SizeEstimate {
    // Exact sizing for `DirectFixedRootPlan` avoids over-resizing and slack `memset` on flat
    // fixed-binary roots such as W2b (`u32×64`: exactly 65 nodes, 0 slab bytes, 256 wire bytes).
    if let Some(dfr) = plan.direct_fixed_root {
        if let Some(fops) = plan
            .fixed_seq_fused_ops
            .get(usize::from(dfr.name_table_idx))
        {
            if !fops.is_empty() && fused_seq_is_jit_supported(fops) {
                let mut total_occs = 0usize;
                let mut total_bytes = 0usize;
                let mut total_wire = 0usize;
                for f in fops.iter() {
                    total_occs = total_occs.saturating_add(usize::from(f.repeat_count));
                    total_wire = total_wire.saturating_add(f.step_bytes as usize);
                    if matches!(
                        f.op,
                        AlignedScalarOp::AsciiPlain { .. }
                            | AlignedScalarOp::AsciiTrimRight { .. }
                            | AlignedScalarOp::AsciiPadRight { .. }
                            | AlignedScalarOp::AsciiTrimOnly { .. }
                            | AlignedScalarOp::AsciiGeneral
                    ) {
                        total_bytes = total_bytes.saturating_add(f.step_bytes as usize);
                    }
                }
                return SizeEstimate {
                    base_nodes: 1usize.saturating_add(total_occs),
                    base_bytes: total_bytes,
                    min_iter_wire_bytes: 0,
                    per_iter_max_nodes: 0,
                    per_iter_max_bytes: 0,
                    base_unparse_wire: total_wire,
                    per_child_max_wire: 0,
                };
            }
        }
    }

    let mut est = SizeEstimate {
        base_nodes: 2,
        base_bytes: 0,
        min_iter_wire_bytes: 0,
        per_iter_max_nodes: 0,
        per_iter_max_bytes: 0,
        base_unparse_wire: 0,
        per_child_max_wire: 0,
    };
    let mut in_outer_dot_loop = false;
    let mut dot_loop_end = 0usize;
    let mut dot_loop_min_wire = usize::MAX;
    let mut dot_loop_max_nodes = 0usize;
    let mut dot_loop_max_bytes = 0usize;
    let mut choice_branch_nodes = 0usize;
    let mut choice_branch_bytes = 0usize;
    let mut choice_branch_min_wire = usize::MAX;
    let mut choice_branch_max_wire = 0usize;
    let mut in_choice_branch = false;
    let mut choice_end_pc = 0usize;

    // Collect `max_pc` of each `ChoiceLookAhead` target to identify branch spans conservatively.
    let mut branch_max_nodes: usize = 0;
    let mut branch_max_bytes: usize = 0;
    let mut branch_max_wire: usize = 0;
    let mut loop_stack: Vec<(usize, usize)> = Vec::new();

    for (pc, op) in plan.parse_ops.iter().enumerate() {
        if in_outer_dot_loop && pc >= dot_loop_end {
            in_outer_dot_loop = false;
            est.min_iter_wire_bytes = if dot_loop_min_wire == usize::MAX {
                1
            } else {
                dot_loop_min_wire.max(1)
            };
            est.per_iter_max_nodes = dot_loop_max_nodes.max(1);
            est.per_iter_max_bytes = dot_loop_max_bytes;
        }
        if in_choice_branch && pc >= choice_end_pc {
            in_choice_branch = false;
            if in_outer_dot_loop {
                dot_loop_max_nodes = dot_loop_max_nodes.saturating_add(branch_max_nodes);
                dot_loop_max_bytes = dot_loop_max_bytes.saturating_add(branch_max_bytes);
                if choice_branch_min_wire != usize::MAX {
                    dot_loop_min_wire = dot_loop_min_wire.min(choice_branch_min_wire);
                }
            } else {
                est.base_nodes = est.base_nodes.saturating_add(branch_max_nodes);
                est.base_bytes = est.base_bytes.saturating_add(branch_max_bytes);
                est.base_unparse_wire = est.base_unparse_wire.saturating_add(branch_max_wire);
            }
        }
        let mult = loop_stack
            .iter()
            .fold(1usize, |acc, &(_, c)| acc.saturating_mul(c));
        match *op {
            ParseOp::EnterComplex {
                expected_bits,
                leading_skip_bits,
                ..
            } => {
                if in_choice_branch {
                    choice_branch_nodes = choice_branch_nodes.saturating_add(mult);
                    if let Some(bits) = expected_bits {
                        let b = (bits as usize).saturating_add(leading_skip_bits as usize) / 8;
                        choice_branch_min_wire = choice_branch_min_wire.min(b);
                        choice_branch_max_wire = choice_branch_max_wire.max(b);
                        branch_max_wire = branch_max_wire.max(b);
                    }
                } else if in_outer_dot_loop {
                    dot_loop_max_nodes = dot_loop_max_nodes.saturating_add(mult);
                    if let Some(bits) = expected_bits {
                        let b = (bits as usize).saturating_add(leading_skip_bits as usize) / 8;
                        dot_loop_min_wire = dot_loop_min_wire.min(b);
                        est.per_child_max_wire = est.per_child_max_wire.max(b);
                    }
                } else {
                    est.base_nodes = est.base_nodes.saturating_add(mult);
                    if let Some(bits) = expected_bits {
                        est.base_unparse_wire =
                            est.base_unparse_wire.saturating_add((bits as usize) / 8);
                    }
                }
            }
            ParseOp::RunFixedBinarySeq { name_table_idx, .. } => {
                if let Some(fops) = plan.fixed_seq_fused_ops.get(usize::from(name_table_idx)) {
                    let mut n_cnt = 0usize;
                    let mut b_cnt = 0usize;
                    let mut w_cnt = 0usize;
                    for f in fops.iter() {
                        n_cnt = n_cnt.saturating_add(usize::from(f.repeat_count));
                        w_cnt = w_cnt.saturating_add(f.step_bytes as usize);
                        if matches!(
                            f.op,
                            AlignedScalarOp::AsciiPlain { .. }
                                | AlignedScalarOp::AsciiTrimRight { .. }
                                | AlignedScalarOp::AsciiGeneral
                        ) {
                            b_cnt = b_cnt.saturating_add(f.step_bytes as usize);
                        }
                    }
                    n_cnt = n_cnt.saturating_mul(mult);
                    b_cnt = b_cnt.saturating_mul(mult);
                    w_cnt = w_cnt.saturating_mul(mult);
                    if in_choice_branch {
                        choice_branch_nodes = choice_branch_nodes.saturating_add(n_cnt);
                        choice_branch_bytes = choice_branch_bytes.saturating_add(b_cnt);
                        branch_max_wire = branch_max_wire.max(w_cnt);
                    } else if in_outer_dot_loop {
                        dot_loop_max_nodes = dot_loop_max_nodes.saturating_add(n_cnt);
                        dot_loop_max_bytes = dot_loop_max_bytes.saturating_add(b_cnt);
                        est.per_child_max_wire = est.per_child_max_wire.saturating_add(w_cnt);
                    } else {
                        est.base_nodes = est.base_nodes.saturating_add(n_cnt);
                        est.base_bytes = est.base_bytes.saturating_add(b_cnt);
                        est.base_unparse_wire = est.base_unparse_wire.saturating_add(w_cnt);
                    }
                }
            }
            ParseOp::ParseSimpleElement { term_id, .. } => {
                let (b_cnt, w_cnt) = plan
                    .simple_term_byte_sizes(term_id)
                    .unwrap_or_else(|| simple_term_byte_sizes(schema, term_id));
                let n_cnt = mult;
                let b_cnt = b_cnt.saturating_mul(mult);
                let w_cnt = w_cnt.saturating_mul(mult);
                if in_choice_branch {
                    choice_branch_nodes = choice_branch_nodes.saturating_add(n_cnt);
                    choice_branch_bytes = choice_branch_bytes.saturating_add(b_cnt);
                    branch_max_wire = branch_max_wire.max(w_cnt);
                } else if in_outer_dot_loop {
                    dot_loop_max_nodes = dot_loop_max_nodes.saturating_add(n_cnt);
                    dot_loop_max_bytes = dot_loop_max_bytes.saturating_add(b_cnt);
                    est.per_child_max_wire = est.per_child_max_wire.saturating_add(w_cnt);
                } else {
                    est.base_nodes = est.base_nodes.saturating_add(n_cnt);
                    est.base_bytes = est.base_bytes.saturating_add(b_cnt);
                    est.base_unparse_wire = est.base_unparse_wire.saturating_add(w_cnt);
                }
            }
            ParseOp::LoopFixedBegin { count, end_pc } => {
                loop_stack.push((end_pc as usize, count as usize));
            }
            ParseOp::LoopExprBegin { term_id, end_pc } => {
                let max_c = schema
                    .semantic_term(term_id)
                    .and_then(SemanticTerm::max_occurs)
                    .unwrap_or(16)
                    .min(64);
                loop_stack.push((end_pc as usize, max_c));
            }
            ParseOp::LoopDotPatternBegin { end_pc, .. } => {
                if !in_outer_dot_loop {
                    in_outer_dot_loop = true;
                    dot_loop_end = end_pc as usize;
                    dot_loop_min_wire = usize::MAX;
                    dot_loop_max_nodes = 0;
                    dot_loop_max_bytes = 0;
                }
            }
            ParseOp::LoopEnd { .. } => {
                if let Some(&(end_pc, _)) = loop_stack.last() {
                    if pc.saturating_add(1) >= end_pc {
                        loop_stack.pop();
                    }
                }
            }
            ParseOp::ChoiceLookAhead { .. } => {
                in_choice_branch = true;
                choice_end_pc = plan
                    .parse_ops
                    .iter()
                    .enumerate()
                    .skip(pc.saturating_add(1))
                    .filter_map(|(i, o)| match *o {
                        ParseOp::Jump(t) if (t as usize) > i => Some(t as usize),
                        _ => None,
                    })
                    .max()
                    .unwrap_or(pc.saturating_add(1));
                choice_branch_nodes = 0;
                choice_branch_bytes = 0;
                choice_branch_min_wire = usize::MAX;
                choice_branch_max_wire = 0;
                branch_max_nodes = 0;
                branch_max_bytes = 0;
                branch_max_wire = 0;
            }
            ParseOp::Jump(_) if in_choice_branch => {
                branch_max_nodes = branch_max_nodes.max(choice_branch_nodes);
                branch_max_bytes = branch_max_bytes.max(choice_branch_bytes);
                branch_max_wire = branch_max_wire.max(choice_branch_max_wire);
                choice_branch_nodes = 0;
                choice_branch_bytes = 0;
                choice_branch_max_wire = 0;
            }
            _ => {}
        }
        while let Some(&(end_pc, _)) = loop_stack.last() {
            if pc.saturating_add(1) >= end_pc {
                loop_stack.pop();
            } else {
                break;
            }
        }
    }
    if in_outer_dot_loop {
        est.min_iter_wire_bytes = if dot_loop_min_wire == usize::MAX {
            1
        } else {
            dot_loop_min_wire.max(1)
        };
        est.per_iter_max_nodes = dot_loop_max_nodes.max(1);
        est.per_iter_max_bytes = dot_loop_max_bytes;
    }
    // Add modest headroom for root/container accounting.
    est.base_nodes = est.base_nodes.saturating_add(4);
    est.base_bytes = est.base_bytes.saturating_add(16);
    est.base_unparse_wire = est.base_unparse_wire.saturating_add(64);
    est.per_child_max_wire = est.per_child_max_wire.max(64);
    est
}

/// Returns conservative `(slab_bytes, wire_bytes)` for a simple element term.
fn simple_term_byte_sizes(schema: &SemanticSchema, term_id: NodeId) -> (usize, usize) {
    let Some(term) = schema.semantic_term(term_id) else {
        return (0, 8);
    };
    let SemanticTermKind::SimpleElement { codec, .. } = &term.kind else {
        return (0, 8);
    };
    match codec {
        PhysicalCodecPlan::BinaryStandardInt {
            implicit_bits,
            explicit_bits,
            ..
        } => {
            let bits = explicit_bits.unwrap_or(usize::from(*implicit_bits));
            (0, bits.div_ceil(8))
        }
        PhysicalCodecPlan::BinaryFloat { is_double, .. } => (0, if *is_double { 8 } else { 4 }),
        PhysicalCodecPlan::BinaryBoolean { explicit_bits, .. } => {
            (0, explicit_bits.unwrap_or(32).div_ceil(8))
        }
        PhysicalCodecPlan::TextString {
            fixed_bit_length: Some(bits),
            ..
        } => {
            let b = bits.div_ceil(8);
            (b, b)
        }
        PhysicalCodecPlan::BinaryCalendar {
            rep: BinaryCalendarRep::Bcd,
            ..
        } => {
            let b = term
                .calendar_plan(schema)
                .and_then(|c| c.bcd_layout.as_ref())
                .map_or(3, |l| usize::from(l.byte_len));
            (0, b)
        }
        _ => (0, 8),
    }
}

/// Returns `true` when every op in `fops` compiles directly to native Cranelift IR.
#[inline]
fn fused_seq_is_jit_supported(fops: &[FusedAlignedOp]) -> bool {
    fops.iter().all(|f| {
        !matches!(
            f.op,
            AlignedScalarOp::BoolGeneral
                | AlignedScalarOp::AsciiGeneral
                | AlignedScalarOp::BcdGeneral { .. }
        )
    })
}

/// Extracts `LoadRelPath { up: 1, step_count: 1 }` sibling QName index for `LoopExprBegin`.
fn resolve_sibling_count_qname_idx(
    schema: &SemanticSchema,
    plan: &LinearBytecodePlan,
    term_id: NodeId,
) -> Option<u32> {
    if let Some(spec) = plan.loop_expr_spec(term_id) {
        return spec.sibling_count_qname_idx;
    }
    let ep = schema.expr_plan(term_id)?;
    let eid: ExprId = ep.occurs_count_expr?;
    let entry = schema.expr_entry(eid)?;
    let BoundExprOp::Bytecode(ref prog) = entry.bound_op.as_ref()? else {
        return None;
    };
    if prog.ops.len() != 1 {
        return None;
    }
    let Some(ExprOp::LoadRelPath {
        up: 1,
        name_start,
        step_count: 1,
    }) = prog.ops.first().copied()
    else {
        return None;
    };
    let name = prog.names.get(usize::from(name_start))?.as_ref();
    let idx = plan.qnames.iter().position(|q| q.local_name == name)?;
    u32::try_from(idx).ok()
}

/// Extracts `CountRelPath { up: 1, step_count: 1 }` sibling QName index for `outputValueCalc`.
fn resolve_ovc_count_sibling_qname_idx(
    schema: &SemanticSchema,
    plan: &LinearBytecodePlan,
    term_id: NodeId,
) -> Option<u32> {
    if let Some(spec) = plan.loop_expr_spec(term_id) {
        return spec.ovc_count_sibling_qname_idx;
    }
    let ep = schema.expr_plan(term_id)?;
    let eid: ExprId = ep.ovc_expr?;
    let entry = schema.expr_entry(eid)?;
    let BoundExprOp::Bytecode(ref prog) = entry.bound_op.as_ref()? else {
        return None;
    };
    if prog.ops.len() != 1 {
        return None;
    }
    let Some(ExprOp::CountRelPath {
        up: 1,
        name_start,
        step_count: 1,
    }) = prog.ops.first().copied()
    else {
        return None;
    };
    let name = prog.names.get(usize::from(name_start))?.as_ref();
    let idx = plan.qnames.iter().position(|q| q.local_name == name)?;
    u32::try_from(idx).ok()
}

/// Returns `true` if `host_is_le` differs from `op_is_be` and multi-byte swap is needed.
#[inline]
const fn needs_swap(be: bool) -> bool {
    if cfg!(target_endian = "little") {
        be
    } else {
        !be
    }
}

/// Returns an unaligned Cranelift load of `ty` from `base + off`.
fn load_unaligned(bcx: &mut FunctionBuilder<'_>, ty: Type, base: Value, off: i32) -> Value {
    bcx.ins().load(ty, unaligned_mem_flags(), base, off)
}

/// Emits an unaligned Cranelift store of `val` to `base + off`.
fn store_unaligned(bcx: &mut FunctionBuilder<'_>, val: Value, base: Value, off: i32) {
    bcx.ins().store(unaligned_mem_flags(), val, base, off);
}

/// Computes `ptr + idx * stride_bytes` in `I64`.
fn slot_elem_ptr(bcx: &mut FunctionBuilder<'_>, slot: StackSlot, idx: Value, stride: i64) -> Value {
    let base = bcx.ins().stack_addr(types::I64, slot, 0);
    elem_ptr(bcx, base, idx, stride)
}

fn elem_ptr(bcx: &mut FunctionBuilder<'_>, base: Value, idx: Value, stride: i64) -> Value {
    let idx64 = if bcx.func.dfg.value_type(idx) == types::I64 {
        idx
    } else {
        bcx.ins().uextend(types::I64, idx)
    };
    let off = bcx.ins().imul_imm_s(idx64, stride);
    bcx.ins().iadd(base, off)
}

/// Emits a byte-swap when `be` differs from host endianness.
fn maybe_bswap(bcx: &mut FunctionBuilder<'_>, val: Value, be: bool) -> Value {
    if needs_swap(be) {
        bcx.ins().bswap(val)
    } else {
        val
    }
}

/// Stores a common leaf node header (`parent`, `first_child=NONE`, `last_child=NONE`,
/// `next_sibling`, `child_count=0`, `name_and_flags`) at `node_ptr`.
///
/// On little-endian hosts, packs the six 32-bit fields into three 64-bit stores to halve
/// store-unit pressure across flat fixed-binary arrays.
fn emit_store_leaf_header(
    bcx: &mut FunctionBuilder<'_>,
    node_ptr: Value,
    parent_idx: Value,
    next_sib: Value,
    name_id: u32,
) {
    #[cfg(target_endian = "little")]
    {
        let p64 = bcx.ins().uextend(types::I64, parent_idx);
        let fc_mask = bcx
            .ins()
            .iconst(types::I64, 0xFFFF_FFFF_0000_0000u64 as i64);
        let parent_fc = bcx.ins().bor(p64, fc_mask);
        let ns64 = bcx.ins().uextend(types::I64, next_sib);
        let ns_hi = bcx.ins().ishl_imm_s(ns64, 32);
        let lc_base = bcx.ins().iconst(types::I64, 0x0000_0000_FFFF_FFFFi64);
        let lc_ns = bcx.ins().bor(lc_base, ns_hi);
        let cc_nf = bcx
            .ins()
            .iconst(types::I64, pack_name_flags(name_id, 0) << 32);
        store_unaligned(bcx, parent_fc, node_ptr, OFF_PARENT);
        store_unaligned(bcx, lc_ns, node_ptr, OFF_LAST_CHILD);
        store_unaligned(bcx, cc_nf, node_ptr, OFF_CHILD_COUNT);
    }
    #[cfg(not(target_endian = "little"))]
    {
        let none = bcx.ins().iconst(types::I32, -1i64);
        let zero = bcx.ins().iconst(types::I32, 0);
        let nf = bcx.ins().iconst(types::I32, pack_name_flags(name_id, 0));
        store_unaligned(bcx, parent_idx, node_ptr, OFF_PARENT);
        store_unaligned(bcx, none, node_ptr, OFF_FIRST_CHILD);
        store_unaligned(bcx, none, node_ptr, OFF_LAST_CHILD);
        store_unaligned(bcx, next_sib, node_ptr, OFF_NEXT_SIBLING);
        store_unaligned(bcx, zero, node_ptr, OFF_CHILD_COUNT);
        store_unaligned(bcx, nf, node_ptr, OFF_NAME_AND_FLAGS);
    }
}

/// Emits Cranelift IR decoding one `AlignedScalarOp` occurrence from `wire_ptr` into `node_ptr`.
///
/// Updates `bytes_pos_var` for ASCII fields and branches to `bail_block` on non-ASCII, invalid
/// boolean rep, invalid BCD nibble/range, or slab capacity overflow.
#[allow(clippy::too_many_arguments)]
fn emit_decode_aligned_scalar(
    bcx: &mut FunctionBuilder<'_>,
    op: AlignedScalarOp,
    byte_len: u16,
    wire_ptr: Value,
    node_ptr: Value,
    bytes_ptr: Value,
    bytes_cap: Value,
    bytes_pos_var: Variable,
    bail_block: Block,
) -> bool {
    let st_val = bcx.ins().iconst(types::I8, STATE_VALUE);
    let store_tags = |bcx: &mut FunctionBuilder<'_>, vtag: i64| {
        let vt = bcx.ins().iconst(types::I8, vtag);
        store_unaligned(bcx, st_val, node_ptr, OFF_STATE_TAG);
        store_unaligned(bcx, vt, node_ptr, OFF_VAL_TAG);
    };
    match op {
        AlignedScalarOp::U8 => {
            let v = load_unaligned(bcx, types::I8, wire_ptr, 0);
            store_tags(bcx, VAL_UBYTE);
            store_unaligned(bcx, v, node_ptr, OFF_VAL_PAYLOAD);
        }
        AlignedScalarOp::I8 => {
            let v = load_unaligned(bcx, types::I8, wire_ptr, 0);
            store_tags(bcx, VAL_BYTE);
            store_unaligned(bcx, v, node_ptr, OFF_VAL_PAYLOAD);
        }
        AlignedScalarOp::U16Be | AlignedScalarOp::U16Le => {
            let be = matches!(op, AlignedScalarOp::U16Be);
            let raw = load_unaligned(bcx, types::I16, wire_ptr, 0);
            let v = maybe_bswap(bcx, raw, be);
            store_tags(bcx, VAL_USHORT);
            store_unaligned(bcx, v, node_ptr, OFF_VAL_PAYLOAD);
        }
        AlignedScalarOp::I16Be | AlignedScalarOp::I16Le => {
            let be = matches!(op, AlignedScalarOp::I16Be);
            let raw = load_unaligned(bcx, types::I16, wire_ptr, 0);
            let v = maybe_bswap(bcx, raw, be);
            store_tags(bcx, VAL_SHORT);
            store_unaligned(bcx, v, node_ptr, OFF_VAL_PAYLOAD);
        }
        AlignedScalarOp::U32Be | AlignedScalarOp::U32Le => {
            let be = matches!(op, AlignedScalarOp::U32Be);
            let raw = load_unaligned(bcx, types::I32, wire_ptr, 0);
            let v = maybe_bswap(bcx, raw, be);
            store_tags(bcx, VAL_UINT);
            store_unaligned(bcx, v, node_ptr, OFF_VAL_PAYLOAD);
        }
        AlignedScalarOp::I32Be | AlignedScalarOp::I32Le => {
            let be = matches!(op, AlignedScalarOp::I32Be);
            let raw = load_unaligned(bcx, types::I32, wire_ptr, 0);
            let v = maybe_bswap(bcx, raw, be);
            store_tags(bcx, VAL_INT);
            store_unaligned(bcx, v, node_ptr, OFF_VAL_PAYLOAD);
        }
        AlignedScalarOp::U64Be | AlignedScalarOp::U64Le => {
            let be = matches!(op, AlignedScalarOp::U64Be);
            let raw = load_unaligned(bcx, types::I64, wire_ptr, 0);
            let v = maybe_bswap(bcx, raw, be);
            store_tags(bcx, VAL_ULONG);
            store_unaligned(bcx, v, node_ptr, OFF_VAL_PAYLOAD);
        }
        AlignedScalarOp::I64Be | AlignedScalarOp::I64Le => {
            let be = matches!(op, AlignedScalarOp::I64Be);
            let raw = load_unaligned(bcx, types::I64, wire_ptr, 0);
            let v = maybe_bswap(bcx, raw, be);
            store_tags(bcx, VAL_LONG);
            store_unaligned(bcx, v, node_ptr, OFF_VAL_PAYLOAD);
        }
        AlignedScalarOp::F32Be | AlignedScalarOp::F32Le => {
            let be = matches!(op, AlignedScalarOp::F32Be);
            let raw = load_unaligned(bcx, types::I32, wire_ptr, 0);
            let v = maybe_bswap(bcx, raw, be);
            store_tags(bcx, VAL_FLOAT);
            store_unaligned(bcx, v, node_ptr, OFF_VAL_PAYLOAD);
        }
        AlignedScalarOp::F64Be | AlignedScalarOp::F64Le => {
            let be = matches!(op, AlignedScalarOp::F64Be);
            let raw = load_unaligned(bcx, types::I64, wire_ptr, 0);
            let v = maybe_bswap(bcx, raw, be);
            store_tags(bcx, VAL_DOUBLE);
            store_unaligned(bcx, v, node_ptr, OFF_VAL_PAYLOAD);
        }
        AlignedScalarOp::BoolU8 {
            true_rep,
            false_rep,
        } => {
            let raw = load_unaligned(bcx, types::I8, wire_ptr, 0);
            let is_t = bcx.ins().icmp_imm_s(IntCC::Equal, raw, i64::from(true_rep));
            let is_f = bcx
                .ins()
                .icmp_imm_s(IntCC::Equal, raw, i64::from(false_rep));
            let valid = bcx.ins().bor(is_t, is_f);
            let ok_blk = bcx.create_block();
            bcx.ins().brif(valid, ok_blk, &[], bail_block, &[]);
            bcx.seal_block(ok_blk);
            bcx.switch_to_block(ok_blk);
            store_tags(bcx, VAL_BOOL);
            store_unaligned(bcx, is_t, node_ptr, OFF_VAL_PAYLOAD);
        }
        AlignedScalarOp::AsciiPlain { .. }
        | AlignedScalarOp::AsciiPadRight { .. }
        | AlignedScalarOp::AsciiTrimRight { .. }
        | AlignedScalarOp::AsciiTrimOnly { .. } => {
            let trim_pad = match op {
                AlignedScalarOp::AsciiTrimRight { trim_pad, .. }
                | AlignedScalarOp::AsciiTrimOnly { trim_pad, .. } => Some(trim_pad),
                _ => None,
            };
            let blen = i64::from(byte_len);
            // Right-trim loop when configured.
            let len_var = bcx.declare_var(types::I64);
            let init_len = bcx.ins().iconst(types::I64, blen);
            bcx.def_var(len_var, init_len);
            if let Some(pad) = trim_pad {
                let trim_hdr = bcx.create_block();
                let trim_body = bcx.create_block();
                let trim_done = bcx.create_block();
                bcx.ins().jump(trim_hdr, &[]);
                bcx.switch_to_block(trim_hdr);
                let l = bcx.use_var(len_var);
                let gt0 = bcx.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, l, 0);
                bcx.ins().brif(gt0, trim_body, &[], trim_done, &[]);
                bcx.switch_to_block(trim_body);
                let lm1 = bcx.ins().iadd_imm_s(l, -1);
                let p = bcx.ins().iadd(wire_ptr, lm1);
                let ch = load_unaligned(bcx, types::I8, p, 0);
                let eq_pad = bcx.ins().icmp_imm_s(IntCC::Equal, ch, i64::from(pad));
                let set_blk = bcx.create_block();
                bcx.ins().brif(eq_pad, set_blk, &[], trim_done, &[]);
                bcx.seal_block(set_blk);
                bcx.switch_to_block(set_blk);
                bcx.def_var(len_var, lm1);
                bcx.ins().jump(trim_hdr, &[]);
                bcx.seal_block(trim_hdr);
                bcx.seal_block(trim_body);
                bcx.seal_block(trim_done);
                bcx.switch_to_block(trim_done);
            }
            let tlen = bcx.use_var(len_var);
            let bpos = bcx.use_var(bytes_pos_var);
            let new_bpos = bcx.ins().iadd(bpos, tlen);
            let cap_ok = bcx
                .ins()
                .icmp(IntCC::UnsignedLessThanOrEqual, new_bpos, bytes_cap);
            let copy_blk = bcx.create_block();
            bcx.ins().brif(cap_ok, copy_blk, &[], bail_block, &[]);
            bcx.seal_block(copy_blk);
            bcx.switch_to_block(copy_blk);

            // Copy & bitwise-OR ASCII check (`(or_acc & 0x80) == 0`).
            let dst_base = bcx.ins().iadd(bytes_ptr, bpos);
            let idx_var = bcx.declare_var(types::I64);
            let or_var = bcx.declare_var(types::I8);
            let zero64 = bcx.ins().iconst(types::I64, 0);
            let zero8 = bcx.ins().iconst(types::I8, 0);
            bcx.def_var(idx_var, zero64);
            bcx.def_var(or_var, zero8);
            let lp_hdr = bcx.create_block();
            let lp_body = bcx.create_block();
            let lp_done = bcx.create_block();
            bcx.ins().jump(lp_hdr, &[]);
            bcx.switch_to_block(lp_hdr);
            let i = bcx.use_var(idx_var);
            let more = bcx.ins().icmp(IntCC::UnsignedLessThan, i, tlen);
            bcx.ins().brif(more, lp_body, &[], lp_done, &[]);
            bcx.switch_to_block(lp_body);
            let sp = bcx.ins().iadd(wire_ptr, i);
            let dp = bcx.ins().iadd(dst_base, i);
            let ch = load_unaligned(bcx, types::I8, sp, 0);
            store_unaligned(bcx, ch, dp, 0);
            let prev_or = bcx.use_var(or_var);
            let next_or = bcx.ins().bor(prev_or, ch);
            bcx.def_var(or_var, next_or);
            let ip1 = bcx.ins().iadd_imm_s(i, 1);
            bcx.def_var(idx_var, ip1);
            bcx.ins().jump(lp_hdr, &[]);
            bcx.seal_block(lp_hdr);
            bcx.seal_block(lp_body);
            bcx.seal_block(lp_done);
            bcx.switch_to_block(lp_done);

            let final_or = bcx.use_var(or_var);
            let non_ascii = bcx.ins().band_imm_s(final_or, 0x80);
            let ascii_ok = bcx.ins().icmp_imm_s(IntCC::Equal, non_ascii, 0);
            let done_blk = bcx.create_block();
            bcx.ins().brif(ascii_ok, done_blk, &[], bail_block, &[]);
            bcx.seal_block(done_blk);
            bcx.switch_to_block(done_blk);

            bcx.def_var(bytes_pos_var, new_bpos);
            let off32 = bcx.ins().ireduce(types::I32, bpos);
            let len32 = bcx.ins().ireduce(types::I32, tlen);
            store_tags(bcx, VAL_STRING);
            store_unaligned(bcx, off32, node_ptr, OFF_VAL_PAYLOAD);
            store_unaligned(bcx, len32, node_ptr, OFF_VAL_SPAN_LEN);
        }
        AlignedScalarOp::BcdTimeHms { hour12 } => {
            if byte_len != 3 {
                return false;
            }
            let decode_bcd_byte =
                |bcx: &mut FunctionBuilder<'_>, raw_b: Value, max_val: i64| -> Value {
                    let hi = bcx.ins().ushr_imm_s(raw_b, 4);
                    let lo = bcx.ins().band_imm_s(raw_b, 0x0F);
                    let hi_ok = bcx.ins().icmp_imm_s(IntCC::UnsignedLessThan, hi, 10);
                    let lo_ok = bcx.ins().icmp_imm_s(IntCC::UnsignedLessThan, lo, 10);
                    let nib_ok = bcx.ins().band(hi_ok, lo_ok);
                    let hi10 = bcx.ins().imul_imm_s(hi, 10);
                    let val = bcx.ins().iadd(hi10, lo);
                    let rng_ok = bcx
                        .ins()
                        .icmp_imm_s(IntCC::UnsignedLessThanOrEqual, val, max_val);
                    let ok = bcx.ins().band(nib_ok, rng_ok);
                    let cont = bcx.create_block();
                    bcx.ins().brif(ok, cont, &[], bail_block, &[]);
                    bcx.seal_block(cont);
                    bcx.switch_to_block(cont);
                    val
                };
            let b0 = load_unaligned(bcx, types::I8, wire_ptr, 0);
            let b1 = load_unaligned(bcx, types::I8, wire_ptr, 1);
            let b2 = load_unaligned(bcx, types::I8, wire_ptr, 2);
            let h_raw = decode_bcd_byte(bcx, b0, if hour12 { 12 } else { 23 });
            let h = if hour12 {
                let h_ge1 = bcx
                    .ins()
                    .icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, h_raw, 1);
                let cont = bcx.create_block();
                bcx.ins().brif(h_ge1, cont, &[], bail_block, &[]);
                bcx.seal_block(cont);
                bcx.switch_to_block(cont);
                let is12 = bcx.ins().icmp_imm_s(IntCC::Equal, h_raw, 12);
                let z8 = bcx.ins().iconst(types::I8, 0);
                bcx.ins().select(is12, z8, h_raw)
            } else {
                h_raw
            };
            let m = decode_bcd_byte(bcx, b1, 59);
            let s = decode_bcd_byte(bcx, b2, 59);

            let zero32 = bcx.ins().iconst(types::I32, 0);
            let tz_none = bcx.ins().iconst(types::I16, i64::from(TZ_NONE_SENTINEL));
            let zero8 = bcx.ins().iconst(types::I8, 0);
            store_tags(bcx, VAL_TIME);
            store_unaligned(bcx, zero32, node_ptr, OFF_TIME_NANOS);
            store_unaligned(bcx, tz_none, node_ptr, OFF_TIME_TZ);
            store_unaligned(bcx, h, node_ptr, OFF_TIME_HOUR);
            store_unaligned(bcx, m, node_ptr, OFF_TIME_MINUTE);
            store_unaligned(bcx, s, node_ptr, OFF_TIME_SECOND);
            store_unaligned(bcx, zero8, node_ptr, OFF_TIME_FRAC_DIGITS);
        }
        AlignedScalarOp::BoolGeneral
        | AlignedScalarOp::AsciiGeneral
        | AlignedScalarOp::BcdGeneral { .. } => return false,
    }
    true
}

/// Emits Cranelift IR encoding one `AlignedScalarOp` occurrence from `node_ptr` to `wire_ptr`.
///
/// When `check_name_id` is `Some(expected_nid)`, folds the `name_id`, `state_tag`, and `val_tag`
/// checks into a single conditional branch (`brif`) to reduce branch pressure in tight array loops.
#[allow(clippy::too_many_arguments)]
fn emit_encode_aligned_scalar(
    bcx: &mut FunctionBuilder<'_>,
    op: AlignedScalarOp,
    byte_len: u16,
    node_ptr: Value,
    bytes_ptr: Value,
    bytes_len: Value,
    wire_ptr: Value,
    check_name_id: Option<u32>,
    bail_block: Block,
) -> bool {
    let check_tags = |bcx: &mut FunctionBuilder<'_>, expected_vtag: i64| {
        let stag = load_unaligned(bcx, types::I8, node_ptr, OFF_STATE_TAG);
        let vtag = load_unaligned(bcx, types::I8, node_ptr, OFF_VAL_TAG);
        let ok_s = bcx.ins().icmp_imm_s(IntCC::Equal, stag, STATE_VALUE);
        let ok_v = bcx.ins().icmp_imm_s(IntCC::Equal, vtag, expected_vtag);
        let mut ok = bcx.ins().band(ok_s, ok_v);
        if let Some(expected_nid) = check_name_id {
            let nf = load_unaligned(bcx, types::I32, node_ptr, OFF_NAME_AND_FLAGS);
            let nid = bcx.ins().band_imm_s(nf, 0x00FF_FFFF);
            let name_ok = bcx
                .ins()
                .icmp_imm_s(IntCC::Equal, nid, i64::from(expected_nid));
            ok = bcx.ins().band(name_ok, ok);
        }
        let cont = bcx.create_block();
        bcx.ins().brif(ok, cont, &[], bail_block, &[]);
        bcx.seal_block(cont);
        bcx.switch_to_block(cont);
    };
    match op {
        AlignedScalarOp::U8 => {
            check_tags(bcx, VAL_UBYTE);
            let v = load_unaligned(bcx, types::I8, node_ptr, OFF_VAL_PAYLOAD);
            store_unaligned(bcx, v, wire_ptr, 0);
        }
        AlignedScalarOp::I8 => {
            check_tags(bcx, VAL_BYTE);
            let v = load_unaligned(bcx, types::I8, node_ptr, OFF_VAL_PAYLOAD);
            store_unaligned(bcx, v, wire_ptr, 0);
        }
        AlignedScalarOp::U16Be | AlignedScalarOp::U16Le => {
            check_tags(bcx, VAL_USHORT);
            let be = matches!(op, AlignedScalarOp::U16Be);
            let raw = load_unaligned(bcx, types::I16, node_ptr, OFF_VAL_PAYLOAD);
            let v = maybe_bswap(bcx, raw, be);
            store_unaligned(bcx, v, wire_ptr, 0);
        }
        AlignedScalarOp::I16Be | AlignedScalarOp::I16Le => {
            check_tags(bcx, VAL_SHORT);
            let be = matches!(op, AlignedScalarOp::I16Be);
            let raw = load_unaligned(bcx, types::I16, node_ptr, OFF_VAL_PAYLOAD);
            let v = maybe_bswap(bcx, raw, be);
            store_unaligned(bcx, v, wire_ptr, 0);
        }
        AlignedScalarOp::U32Be | AlignedScalarOp::U32Le => {
            check_tags(bcx, VAL_UINT);
            let be = matches!(op, AlignedScalarOp::U32Be);
            let raw = load_unaligned(bcx, types::I32, node_ptr, OFF_VAL_PAYLOAD);
            let v = maybe_bswap(bcx, raw, be);
            store_unaligned(bcx, v, wire_ptr, 0);
        }
        AlignedScalarOp::I32Be | AlignedScalarOp::I32Le => {
            check_tags(bcx, VAL_INT);
            let be = matches!(op, AlignedScalarOp::I32Be);
            let raw = load_unaligned(bcx, types::I32, node_ptr, OFF_VAL_PAYLOAD);
            let v = maybe_bswap(bcx, raw, be);
            store_unaligned(bcx, v, wire_ptr, 0);
        }
        AlignedScalarOp::U64Be | AlignedScalarOp::U64Le => {
            check_tags(bcx, VAL_ULONG);
            let be = matches!(op, AlignedScalarOp::U64Be);
            let raw = load_unaligned(bcx, types::I64, node_ptr, OFF_VAL_PAYLOAD);
            let v = maybe_bswap(bcx, raw, be);
            store_unaligned(bcx, v, wire_ptr, 0);
        }
        AlignedScalarOp::I64Be | AlignedScalarOp::I64Le => {
            check_tags(bcx, VAL_LONG);
            let be = matches!(op, AlignedScalarOp::I64Be);
            let raw = load_unaligned(bcx, types::I64, node_ptr, OFF_VAL_PAYLOAD);
            let v = maybe_bswap(bcx, raw, be);
            store_unaligned(bcx, v, wire_ptr, 0);
        }
        AlignedScalarOp::F32Be | AlignedScalarOp::F32Le => {
            check_tags(bcx, VAL_FLOAT);
            let be = matches!(op, AlignedScalarOp::F32Be);
            let raw = load_unaligned(bcx, types::I32, node_ptr, OFF_VAL_PAYLOAD);
            let v = maybe_bswap(bcx, raw, be);
            store_unaligned(bcx, v, wire_ptr, 0);
        }
        AlignedScalarOp::F64Be | AlignedScalarOp::F64Le => {
            check_tags(bcx, VAL_DOUBLE);
            let be = matches!(op, AlignedScalarOp::F64Be);
            let raw = load_unaligned(bcx, types::I64, node_ptr, OFF_VAL_PAYLOAD);
            let v = maybe_bswap(bcx, raw, be);
            store_unaligned(bcx, v, wire_ptr, 0);
        }
        AlignedScalarOp::BoolU8 {
            true_rep,
            false_rep,
        } => {
            check_tags(bcx, VAL_BOOL);
            let b = load_unaligned(bcx, types::I8, node_ptr, OFF_VAL_PAYLOAD);
            let tval = bcx.ins().iconst(types::I8, i64::from(true_rep));
            let fval = bcx.ins().iconst(types::I8, i64::from(false_rep));
            let nz = bcx.ins().icmp_imm_s(IntCC::NotEqual, b, 0);
            let out = bcx.ins().select(nz, tval, fval);
            store_unaligned(bcx, out, wire_ptr, 0);
        }
        AlignedScalarOp::AsciiPlain { .. }
        | AlignedScalarOp::AsciiTrimOnly { .. }
        | AlignedScalarOp::AsciiTrimRight { .. }
        | AlignedScalarOp::AsciiPadRight { .. } => {
            check_tags(bcx, VAL_STRING);
            let pad_byte = match op {
                AlignedScalarOp::AsciiTrimRight { pad, .. }
                | AlignedScalarOp::AsciiPadRight { pad, .. } => Some(pad),
                _ => None,
            };
            let off32 = load_unaligned(bcx, types::I32, node_ptr, OFF_VAL_PAYLOAD);
            let len32 = load_unaligned(bcx, types::I32, node_ptr, OFF_VAL_SPAN_LEN);
            let off = bcx.ins().uextend(types::I64, off32);
            let slen = bcx.ins().uextend(types::I64, len32);
            let end = bcx.ins().iadd(off, slen);
            let in_slab = bcx
                .ins()
                .icmp(IntCC::UnsignedLessThanOrEqual, end, bytes_len);
            let no_ovf = bcx.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, end, off);
            let slab_ok = bcx.ins().band(in_slab, no_ovf);
            let len_ok = if pad_byte.is_some() {
                bcx.ins()
                    .icmp_imm_s(IntCC::UnsignedLessThanOrEqual, slen, i64::from(byte_len))
            } else {
                bcx.ins()
                    .icmp_imm_s(IntCC::Equal, slen, i64::from(byte_len))
            };
            let ok = bcx.ins().band(slab_ok, len_ok);
            let copy_blk = bcx.create_block();
            bcx.ins().brif(ok, copy_blk, &[], bail_block, &[]);
            bcx.seal_block(copy_blk);
            bcx.switch_to_block(copy_blk);

            let src_base = bcx.ins().iadd(bytes_ptr, off);
            let idx_var = bcx.declare_var(types::I64);
            let or_var = bcx.declare_var(types::I8);
            let z64 = bcx.ins().iconst(types::I64, 0);
            let z8 = bcx.ins().iconst(types::I8, 0);
            bcx.def_var(idx_var, z64);
            bcx.def_var(or_var, z8);
            let lp_hdr = bcx.create_block();
            let lp_body = bcx.create_block();
            let lp_done = bcx.create_block();
            bcx.ins().jump(lp_hdr, &[]);
            bcx.switch_to_block(lp_hdr);
            let i = bcx.use_var(idx_var);
            let more = bcx.ins().icmp(IntCC::UnsignedLessThan, i, slen);
            bcx.ins().brif(more, lp_body, &[], lp_done, &[]);
            bcx.switch_to_block(lp_body);
            let sp = bcx.ins().iadd(src_base, i);
            let dp = bcx.ins().iadd(wire_ptr, i);
            let ch = load_unaligned(bcx, types::I8, sp, 0);
            store_unaligned(bcx, ch, dp, 0);
            let prev_or = bcx.use_var(or_var);
            let next_or = bcx.ins().bor(prev_or, ch);
            bcx.def_var(or_var, next_or);
            let ip1 = bcx.ins().iadd_imm_s(i, 1);
            bcx.def_var(idx_var, ip1);
            bcx.ins().jump(lp_hdr, &[]);
            bcx.seal_block(lp_hdr);
            bcx.seal_block(lp_body);
            bcx.seal_block(lp_done);
            bcx.switch_to_block(lp_done);

            let final_or = bcx.use_var(or_var);
            let non_ascii = bcx.ins().band_imm_s(final_or, 0x80);
            let ascii_ok = bcx.ins().icmp_imm_s(IntCC::Equal, non_ascii, 0);
            let after_ascii = bcx.create_block();
            bcx.ins().brif(ascii_ok, after_ascii, &[], bail_block, &[]);
            bcx.seal_block(after_ascii);
            bcx.switch_to_block(after_ascii);

            if let Some(pad) = pad_byte {
                let pad_val = bcx.ins().iconst(types::I8, i64::from(pad));
                let target_len = bcx.ins().iconst(types::I64, i64::from(byte_len));
                let p_hdr = bcx.create_block();
                let p_body = bcx.create_block();
                let p_done = bcx.create_block();
                bcx.ins().jump(p_hdr, &[]);
                bcx.switch_to_block(p_hdr);
                let pi = bcx.use_var(idx_var);
                let p_more = bcx.ins().icmp(IntCC::UnsignedLessThan, pi, target_len);
                bcx.ins().brif(p_more, p_body, &[], p_done, &[]);
                bcx.switch_to_block(p_body);
                let dp = bcx.ins().iadd(wire_ptr, pi);
                store_unaligned(bcx, pad_val, dp, 0);
                let pip1 = bcx.ins().iadd_imm_s(pi, 1);
                bcx.def_var(idx_var, pip1);
                bcx.ins().jump(p_hdr, &[]);
                bcx.seal_block(p_hdr);
                bcx.seal_block(p_body);
                bcx.seal_block(p_done);
                bcx.switch_to_block(p_done);
            }
        }
        AlignedScalarOp::BcdTimeHms { hour12 } => {
            if byte_len != 3 {
                return false;
            }
            check_tags(bcx, VAL_TIME);
            let tz = load_unaligned(bcx, types::I16, node_ptr, OFF_TIME_TZ);
            let frac = load_unaligned(bcx, types::I8, node_ptr, OFF_TIME_FRAC_DIGITS);
            let h_raw = load_unaligned(bcx, types::I8, node_ptr, OFF_TIME_HOUR);
            let m = load_unaligned(bcx, types::I8, node_ptr, OFF_TIME_MINUTE);
            let s = load_unaligned(bcx, types::I8, node_ptr, OFF_TIME_SECOND);
            let ok_tz = bcx
                .ins()
                .icmp_imm_s(IntCC::Equal, tz, i64::from(TZ_NONE_SENTINEL));
            let ok_f = bcx.ins().icmp_imm_s(IntCC::Equal, frac, 0);
            let ok_h = bcx.ins().icmp_imm_s(IntCC::UnsignedLessThan, h_raw, 24);
            let ok_m = bcx.ins().icmp_imm_s(IntCC::UnsignedLessThan, m, 60);
            let ok_s = bcx.ins().icmp_imm_s(IntCC::UnsignedLessThan, s, 60);
            let ok1 = bcx.ins().band(ok_tz, ok_f);
            let ok2 = bcx.ins().band(ok_h, ok_m);
            let ok3 = bcx.ins().band(ok1, ok2);
            let ok = bcx.ins().band(ok3, ok_s);
            let cont = bcx.create_block();
            bcx.ins().brif(ok, cont, &[], bail_block, &[]);
            bcx.seal_block(cont);
            bcx.switch_to_block(cont);

            let h = if hour12 {
                let h32 = bcx.ins().uextend(types::I32, h_raw);
                let hmod = bcx.ins().urem_imm_s(h32, 12);
                let is0 = bcx.ins().icmp_imm_s(IntCC::Equal, hmod, 0);
                let c12 = bcx.ins().iconst(types::I32, 12);
                let sel = bcx.ins().select(is0, c12, hmod);
                bcx.ins().ireduce(types::I8, sel)
            } else {
                h_raw
            };
            let enc_bcd = |bcx: &mut FunctionBuilder<'_>, v: Value| -> Value {
                let v32 = bcx.ins().uextend(types::I32, v);
                let tens = bcx.ins().udiv_imm_s(v32, 10);
                let ones = bcx.ins().urem_imm_s(v32, 10);
                let hi = bcx.ins().ishl_imm_s(tens, 4);
                let b32 = bcx.ins().bor(hi, ones);
                bcx.ins().ireduce(types::I8, b32)
            };
            let b0 = enc_bcd(bcx, h);
            let b1 = enc_bcd(bcx, m);
            let b2 = enc_bcd(bcx, s);
            store_unaligned(bcx, b0, wire_ptr, 0);
            store_unaligned(bcx, b1, wire_ptr, 1);
            store_unaligned(bcx, b2, wire_ptr, 2);
        }
        AlignedScalarOp::BoolGeneral
        | AlignedScalarOp::AsciiGeneral
        | AlignedScalarOp::BcdGeneral { .. } => return false,
    }
    true
}

/// Emits IR linking a contiguous batch of `count` newly written leaf nodes `[first..first+count)`
/// onto parent node `parent_idx` (maintaining `ARENA_CONTIGUOUS_FLAG_MASK` identically to
/// `InfosetArena::ArenaChildBatch::commit_inner`).
fn emit_link_child_batch(
    bcx: &mut FunctionBuilder<'_>,
    nodes_ptr: Value,
    parent_idx: Value,
    first_idx: Value,
    count_val: Value,
) {
    let none = bcx.ins().iconst(types::I32, -1i64);
    let last_p1 = bcx.ins().iadd(first_idx, count_val);
    let last_idx = bcx.ins().iadd_imm_s(last_p1, -1);
    let last_ptr = elem_ptr(bcx, nodes_ptr, last_idx, i64::from(NODE_SIZE));
    store_unaligned(bcx, none, last_ptr, OFF_NEXT_SIBLING);

    let p_ptr = elem_ptr(bcx, nodes_ptr, parent_idx, i64::from(NODE_SIZE));
    let prev_first = load_unaligned(bcx, types::I32, p_ptr, OFF_FIRST_CHILD);
    let prev_last = load_unaligned(bcx, types::I32, p_ptr, OFF_LAST_CHILD);
    let prev_cnt = load_unaligned(bcx, types::I32, p_ptr, OFF_CHILD_COUNT);
    let prev_nf = load_unaligned(bcx, types::I32, p_ptr, OFF_NAME_AND_FLAGS);

    let has_prev = bcx.ins().icmp_imm_s(IntCC::NotEqual, prev_last, -1i64);
    let stitch_blk = bcx.create_block();
    let upd_blk = bcx.create_block();
    bcx.ins().brif(has_prev, stitch_blk, &[], upd_blk, &[]);
    bcx.seal_block(stitch_blk);
    bcx.switch_to_block(stitch_blk);
    let prev_last_ptr = elem_ptr(bcx, nodes_ptr, prev_last, i64::from(NODE_SIZE));
    store_unaligned(bcx, first_idx, prev_last_ptr, OFF_NEXT_SIBLING);
    bcx.ins().jump(upd_blk, &[]);
    bcx.seal_block(upd_blk);
    bcx.switch_to_block(upd_blk);

    let was_empty = bcx.ins().icmp_imm_s(IntCC::Equal, prev_first, -1i64);
    let new_first = bcx.ins().select(was_empty, first_idx, prev_first);
    let mask = i64::from(ARENA_CONTIGUOUS_FLAG_MASK);
    let prev_masked = bcx.ins().band_imm_s(prev_nf, mask);
    let had_contig = bcx.ins().icmp_imm_s(IntCC::NotEqual, prev_masked, 0);
    let prev_lp1 = bcx.ins().iadd_imm_s(prev_last, 1);
    let adj = bcx.ins().icmp(IntCC::Equal, prev_lp1, first_idx);
    let contig_both = bcx.ins().band(had_contig, adj);
    let keep_contig = bcx.ins().bor(was_empty, contig_both);
    let set_nf = bcx.ins().bor_imm_s(prev_nf, mask);
    let clr_nf = bcx.ins().band_imm_s(prev_nf, !mask);
    let new_nf = bcx.ins().select(keep_contig, set_nf, clr_nf);
    let new_cnt = bcx.ins().iadd(prev_cnt, count_val);

    store_unaligned(bcx, new_first, p_ptr, OFF_FIRST_CHILD);
    store_unaligned(bcx, last_idx, p_ptr, OFF_LAST_CHILD);
    store_unaligned(bcx, new_cnt, p_ptr, OFF_CHILD_COUNT);
    store_unaligned(bcx, new_nf, p_ptr, OFF_NAME_AND_FLAGS);
}

/// Emits a full `RunFixedBinarySeq` decode loop directly into `nodes_ptr` + `bytes_ptr`.
#[allow(clippy::too_many_arguments)]
fn emit_parse_fixed_seq(
    bcx: &mut FunctionBuilder<'_>,
    fops: &[FusedAlignedOp],
    src_ptr: Value,
    nodes_ptr: Value,
    nodes_cap: Value,
    bytes_ptr: Value,
    bytes_cap: Value,
    wire_pos_var: Variable,
    active_limit_var: Variable,
    node_idx_var: Variable,
    bytes_pos_var: Variable,
    parent_idx: Value,
    bail_block: Block,
) -> bool {
    if !fused_seq_is_jit_supported(fops) {
        return false;
    }
    let total_wire: i64 = fops.iter().map(|f| i64::from(f.step_bytes)).sum();
    let total_occs: i64 = fops.iter().map(|f| i64::from(f.repeat_count)).sum();

    let wpos = bcx.use_var(wire_pos_var);
    let wend = bcx.ins().iadd_imm_s(wpos, total_wire);
    let lim = bcx.use_var(active_limit_var);
    let wire_ok = bcx.ins().icmp(IntCC::UnsignedLessThanOrEqual, wend, lim);

    let nidx = bcx.use_var(node_idx_var);
    let nend = bcx.ins().iadd_imm_s(nidx, total_occs);
    let n_ok = bcx
        .ins()
        .icmp(IntCC::UnsignedLessThanOrEqual, nend, nodes_cap);
    let ok = bcx.ins().band(wire_ok, n_ok);
    let body_blk = bcx.create_block();
    bcx.ins().brif(ok, body_blk, &[], bail_block, &[]);
    bcx.seal_block(body_blk);
    bcx.switch_to_block(body_blk);

    let first_nidx32 = bcx.ins().ireduce(types::I32, nidx);
    let mut cur_wire_off: i64 = 0;
    let mut cur_node_off: i64 = 0;

    for &fop in fops {
        if fop.repeat_count == 1 {
            let wbase = bcx.ins().iadd(src_ptr, wpos);
            let wptr = bcx.ins().iadd_imm_s(wbase, cur_wire_off);
            let n_cur = bcx.ins().iadd_imm_s(nidx, cur_node_off);
            let nptr = elem_ptr(bcx, nodes_ptr, n_cur, i64::from(NODE_SIZE));
            let n_cur_p1 = bcx.ins().iadd_imm_s(n_cur, 1);
            let next_sib = bcx.ins().ireduce(types::I32, n_cur_p1);
            emit_store_leaf_header(bcx, nptr, parent_idx, next_sib, fop.name_id);
            if !emit_decode_aligned_scalar(
                bcx,
                fop.op,
                fop.byte_len,
                wptr,
                nptr,
                bytes_ptr,
                bytes_cap,
                bytes_pos_var,
                bail_block,
            ) {
                return false;
            }
            cur_wire_off = cur_wire_off.saturating_add(i64::from(fop.byte_len));
            cur_node_off = cur_node_off.saturating_add(1);
        } else {
            // Native counted loop for fixed arrays (e.g., W2b `u32×64`) using running pointers
            // and hoisted loop-invariant header constants to avoid per-element `imul 56`.
            let wptr_var = bcx.declare_var(types::I64);
            let nptr_var = bcx.declare_var(types::I64);
            let nsib_var = bcx.declare_var(types::I32);
            let rem_var = bcx.declare_var(types::I64);

            let w_tmp = bcx.ins().iadd(src_ptr, wpos);
            let w_init = bcx.ins().iadd_imm_s(w_tmp, cur_wire_off);
            let n_base_idx = bcx.ins().iadd_imm_s(nidx, cur_node_off);
            let n_init = elem_ptr(bcx, nodes_ptr, n_base_idx, i64::from(NODE_SIZE));
            let nsib_init64 = bcx.ins().iadd_imm_s(n_base_idx, 1);
            let nsib_init = bcx.ins().ireduce(types::I32, nsib_init64);
            let rem_init = bcx.ins().iconst(types::I64, i64::from(fop.repeat_count));

            bcx.def_var(wptr_var, w_init);
            bcx.def_var(nptr_var, n_init);
            bcx.def_var(nsib_var, nsib_init);
            bcx.def_var(rem_var, rem_init);

            // Hoist loop-invariant leaf header words and tag bytes before the loop header.
            #[cfg(target_endian = "little")]
            let hoisted_parent_fc = {
                let p64 = bcx.ins().uextend(types::I64, parent_idx);
                let fc_mask = bcx
                    .ins()
                    .iconst(types::I64, 0xFFFF_FFFF_0000_0000u64 as i64);
                bcx.ins().bor(p64, fc_mask)
            };
            #[cfg(target_endian = "little")]
            let hoisted_lc_base = bcx.ins().iconst(types::I64, 0x0000_0000_FFFF_FFFFi64);
            #[cfg(target_endian = "little")]
            let hoisted_cc_nf = bcx
                .ins()
                .iconst(types::I64, pack_name_flags(fop.name_id, 0) << 32);

            let lp_hdr = bcx.create_block();
            let lp_body = bcx.create_block();
            let lp_done = bcx.create_block();
            bcx.ins().jump(lp_hdr, &[]);
            bcx.switch_to_block(lp_hdr);
            let rem = bcx.use_var(rem_var);
            let more = bcx.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, rem, 0);
            bcx.ins().brif(more, lp_body, &[], lp_done, &[]);
            bcx.switch_to_block(lp_body);

            let wptr = bcx.use_var(wptr_var);
            let nptr = bcx.use_var(nptr_var);
            let next_sib = bcx.use_var(nsib_var);
            #[cfg(target_endian = "little")]
            {
                let ns64 = bcx.ins().uextend(types::I64, next_sib);
                let ns_hi = bcx.ins().ishl_imm_s(ns64, 32);
                let lc_ns = bcx.ins().bor(hoisted_lc_base, ns_hi);
                store_unaligned(bcx, hoisted_parent_fc, nptr, OFF_PARENT);
                store_unaligned(bcx, lc_ns, nptr, OFF_LAST_CHILD);
                store_unaligned(bcx, hoisted_cc_nf, nptr, OFF_CHILD_COUNT);
            }
            #[cfg(not(target_endian = "little"))]
            {
                emit_store_leaf_header(bcx, nptr, parent_idx, next_sib, fop.name_id);
            }
            if !emit_decode_aligned_scalar(
                bcx,
                fop.op,
                fop.byte_len,
                wptr,
                nptr,
                bytes_ptr,
                bytes_cap,
                bytes_pos_var,
                bail_block,
            ) {
                return false;
            }
            let w_next = bcx.ins().iadd_imm_s(wptr, i64::from(fop.byte_len));
            let n_next = bcx.ins().iadd_imm_s(nptr, i64::from(NODE_SIZE));
            let ns_next = bcx.ins().iadd_imm_s(next_sib, 1);
            let rem_next = bcx.ins().iadd_imm_s(rem, -1);
            bcx.def_var(wptr_var, w_next);
            bcx.def_var(nptr_var, n_next);
            bcx.def_var(nsib_var, ns_next);
            bcx.def_var(rem_var, rem_next);
            bcx.ins().jump(lp_hdr, &[]);
            bcx.seal_block(lp_hdr);
            bcx.seal_block(lp_body);
            bcx.seal_block(lp_done);
            bcx.switch_to_block(lp_done);

            cur_wire_off = cur_wire_off.saturating_add(i64::from(fop.step_bytes));
            cur_node_off = cur_node_off.saturating_add(i64::from(fop.repeat_count));
        }
    }

    let cnt32 = bcx.ins().iconst(types::I32, total_occs);
    emit_link_child_batch(bcx, nodes_ptr, parent_idx, first_nidx32, cnt32);
    bcx.def_var(wire_pos_var, wend);
    bcx.def_var(node_idx_var, nend);
    true
}

/// Emits a full `RunFixedBinarySeq` encode loop directly from `nodes_ptr` + `bytes_ptr`.
#[allow(clippy::too_many_arguments)]
fn emit_unparse_fixed_seq(
    bcx: &mut FunctionBuilder<'_>,
    fops: &[FusedAlignedOp],
    nodes_ptr: Value,
    bytes_ptr: Value,
    bytes_len: Value,
    out_ptr: Value,
    out_cap: Value,
    out_pos_var: Variable,
    cur_child_var: Variable,
    child_end_var: Variable,
    bail_block: Block,
) -> bool {
    if !fused_seq_is_jit_supported(fops) {
        return false;
    }
    let total_wire: i64 = fops.iter().map(|f| i64::from(f.step_bytes)).sum();
    let total_occs: i64 = fops.iter().map(|f| i64::from(f.repeat_count)).sum();

    let opos = bcx.use_var(out_pos_var);
    let oend = bcx.ins().iadd_imm_s(opos, total_wire);
    let cap_ok = bcx
        .ins()
        .icmp(IntCC::UnsignedLessThanOrEqual, oend, out_cap);

    let ccur = bcx.use_var(cur_child_var);
    let cend = bcx.use_var(child_end_var);
    // Require contiguous slice availability (`cend != ARENA_NONE` and `ccur + total_occs <= cend`).
    let is_contig = bcx.ins().icmp_imm_s(IntCC::NotEqual, cend, -1i64);
    let avail = bcx.ins().isub(cend, ccur);
    let cnt_ok = bcx
        .ins()
        .icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, avail, total_occs);
    let c_ok = bcx.ins().band(is_contig, cnt_ok);
    let ok = bcx.ins().band(cap_ok, c_ok);
    let body_blk = bcx.create_block();
    bcx.ins().brif(ok, body_blk, &[], bail_block, &[]);
    bcx.seal_block(body_blk);
    bcx.switch_to_block(body_blk);

    let mut cur_wire_off: i64 = 0;
    let mut cur_node_off: i64 = 0;
    let ccur64 = bcx.ins().uextend(types::I64, ccur);

    for &fop in fops {
        if fop.repeat_count == 1 {
            let n_cur = bcx.ins().iadd_imm_s(ccur64, cur_node_off);
            let nptr = elem_ptr(bcx, nodes_ptr, n_cur, i64::from(NODE_SIZE));
            let wbase = bcx.ins().iadd(out_ptr, opos);
            let wptr = bcx.ins().iadd_imm_s(wbase, cur_wire_off);
            if !emit_encode_aligned_scalar(
                bcx,
                fop.op,
                fop.byte_len,
                nptr,
                bytes_ptr,
                bytes_len,
                wptr,
                Some(fop.name_id),
                bail_block,
            ) {
                return false;
            }
            cur_wire_off = cur_wire_off.saturating_add(i64::from(fop.byte_len));
            cur_node_off = cur_node_off.saturating_add(1);
        } else {
            // Running-pointer counted loop with folded `(name_id, state_tag, val_tag)` guard.
            let nptr_var = bcx.declare_var(types::I64);
            let wptr_var = bcx.declare_var(types::I64);
            let rem_var = bcx.declare_var(types::I64);
            let n_base_idx = bcx.ins().iadd_imm_s(ccur64, cur_node_off);
            let n_init = elem_ptr(bcx, nodes_ptr, n_base_idx, i64::from(NODE_SIZE));
            let w_tmp = bcx.ins().iadd(out_ptr, opos);
            let w_init = bcx.ins().iadd_imm_s(w_tmp, cur_wire_off);
            let rem_init = bcx.ins().iconst(types::I64, i64::from(fop.repeat_count));
            bcx.def_var(nptr_var, n_init);
            bcx.def_var(wptr_var, w_init);
            bcx.def_var(rem_var, rem_init);

            let lp_hdr = bcx.create_block();
            let lp_body = bcx.create_block();
            let lp_done = bcx.create_block();
            bcx.ins().jump(lp_hdr, &[]);
            bcx.switch_to_block(lp_hdr);
            let rem = bcx.use_var(rem_var);
            let more = bcx.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, rem, 0);
            bcx.ins().brif(more, lp_body, &[], lp_done, &[]);
            bcx.switch_to_block(lp_body);

            let nptr = bcx.use_var(nptr_var);
            let wptr = bcx.use_var(wptr_var);
            if !emit_encode_aligned_scalar(
                bcx,
                fop.op,
                fop.byte_len,
                nptr,
                bytes_ptr,
                bytes_len,
                wptr,
                Some(fop.name_id),
                bail_block,
            ) {
                return false;
            }
            let n_next = bcx.ins().iadd_imm_s(nptr, i64::from(NODE_SIZE));
            let w_next = bcx.ins().iadd_imm_s(wptr, i64::from(fop.byte_len));
            let rem_next = bcx.ins().iadd_imm_s(rem, -1);
            bcx.def_var(nptr_var, n_next);
            bcx.def_var(wptr_var, w_next);
            bcx.def_var(rem_var, rem_next);
            bcx.ins().jump(lp_hdr, &[]);
            bcx.seal_block(lp_hdr);
            bcx.seal_block(lp_body);
            bcx.seal_block(lp_done);
            bcx.switch_to_block(lp_done);

            cur_wire_off = cur_wire_off.saturating_add(i64::from(fop.step_bytes));
            cur_node_off = cur_node_off.saturating_add(i64::from(fop.repeat_count));
        }
    }

    let next_ccur = bcx.ins().iadd_imm_s(ccur, total_occs);
    bcx.def_var(out_pos_var, oend);
    bcx.def_var(cur_child_var, next_ccur);
    true
}

/// Emits an inline byte-by-byte comparison against a static ASCII literal at `src_ptr + wpos`.
fn emit_match_literal(
    bcx: &mut FunctionBuilder<'_>,
    src_ptr: Value,
    wire_pos_var: Variable,
    active_limit_var: Variable,
    lit: &[u8],
    bail_block: Block,
) {
    if lit.is_empty() {
        return;
    }
    let wpos = bcx.use_var(wire_pos_var);
    let wend = bcx.ins().iadd_imm_s(wpos, lit.len() as i64);
    let lim = bcx.use_var(active_limit_var);
    let ok_len = bcx.ins().icmp(IntCC::UnsignedLessThanOrEqual, wend, lim);
    let base = bcx.ins().iadd(src_ptr, wpos);
    let mut all_ok = ok_len;
    let cmp_blk = bcx.create_block();
    bcx.ins().brif(ok_len, cmp_blk, &[], bail_block, &[]);
    bcx.seal_block(cmp_blk);
    bcx.switch_to_block(cmp_blk);
    for (idx, &b) in lit.iter().enumerate() {
        let ch = load_unaligned(bcx, types::I8, base, idx as i32);
        let eq = bcx.ins().icmp_imm_s(IntCC::Equal, ch, i64::from(b));
        all_ok = if idx == 0 {
            eq
        } else {
            bcx.ins().band(all_ok, eq)
        };
    }
    let cont = bcx.create_block();
    bcx.ins().brif(all_ok, cont, &[], bail_block, &[]);
    bcx.seal_block(cont);
    bcx.switch_to_block(cont);
    bcx.def_var(wire_pos_var, wend);
}

/// Emits an inline write of a static ASCII literal to `out_ptr + out_pos`.
fn emit_write_literal(
    bcx: &mut FunctionBuilder<'_>,
    out_ptr: Value,
    out_cap: Value,
    out_pos_var: Variable,
    lit: &[u8],
    bail_block: Block,
) {
    if lit.is_empty() {
        return;
    }
    let opos = bcx.use_var(out_pos_var);
    let oend = bcx.ins().iadd_imm_s(opos, lit.len() as i64);
    let ok = bcx
        .ins()
        .icmp(IntCC::UnsignedLessThanOrEqual, oend, out_cap);
    let cont = bcx.create_block();
    bcx.ins().brif(ok, cont, &[], bail_block, &[]);
    bcx.seal_block(cont);
    bcx.switch_to_block(cont);
    let base = bcx.ins().iadd(out_ptr, opos);
    for (idx, &b) in lit.iter().enumerate() {
        let val = bcx.ins().iconst(types::I8, i64::from(b));
        store_unaligned(bcx, val, base, idx as i32);
    }
    bcx.def_var(out_pos_var, oend);
}

/// Emits a byte-fill loop setting `[out_ptr + pos .. out_ptr + target)` to `fill_byte`.
fn emit_fill_to(
    bcx: &mut FunctionBuilder<'_>,
    out_ptr: Value,
    pos: Value,
    target: Value,
    fill_byte: Value,
) {
    let idx_var = bcx.declare_var(types::I64);
    bcx.def_var(idx_var, pos);
    let hdr = bcx.create_block();
    let body = bcx.create_block();
    let done = bcx.create_block();
    bcx.ins().jump(hdr, &[]);
    bcx.switch_to_block(hdr);
    let i = bcx.use_var(idx_var);
    let more = bcx.ins().icmp(IntCC::UnsignedLessThan, i, target);
    bcx.ins().brif(more, body, &[], done, &[]);
    bcx.switch_to_block(body);
    let p = bcx.ins().iadd(out_ptr, i);
    store_unaligned(bcx, fill_byte, p, 0);
    let ip1 = bcx.ins().iadd_imm_s(i, 1);
    bcx.def_var(idx_var, ip1);
    bcx.ins().jump(hdr, &[]);
    bcx.seal_block(hdr);
    bcx.seal_block(body);
    bcx.seal_block(done);
    bcx.switch_to_block(done);
}

/// Emits forward alignment of `pos_var` to `align_bytes` (power of 2).
fn emit_align_forward(bcx: &mut FunctionBuilder<'_>, pos_var: Variable, align_bits: u16) {
    let align_bytes = i64::from(align_bits) / 8;
    if align_bytes <= 1 || !(align_bytes as u64).is_power_of_two() {
        return;
    }
    let mask = align_bytes.saturating_sub(1);
    let p = bcx.use_var(pos_var);
    let p_add = bcx.ins().iadd_imm_s(p, mask);
    let aligned = bcx.ins().band_imm_s(p_add, !mask);
    bcx.def_var(pos_var, aligned);
}

/// Compiles the parse entry point into `module` and returns `(func_id, machine_code)`.
fn compile_parse_fn(
    module: &mut JITModule,
    schema: &SemanticSchema,
    plan: &LinearBytecodePlan,
) -> JitResult<(cranelift_module::FuncId, Vec<u8>)> {
    let ptr_type = module.target_config().pointer_type();
    let sig = build_parse_signature(ptr_type, module.isa().default_call_conv());
    let func_id = module
        .declare_function("dfdl_jit_linear_parse", Linkage::Local, &sig)
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;
    let mut ctx = module.make_context();
    ctx.func.signature = sig;
    let mut fctx = FunctionBuilderContext::new();

    {
        let mut bcx = FunctionBuilder::new(&mut ctx.func, &mut fctx);
        let entry = bcx.create_block();
        bcx.append_block_params_for_function_params(entry);
        bcx.switch_to_block(entry);
        let params: Vec<Value> = bcx.block_params(entry).to_vec();
        let (src_ptr, src_len, nodes_ptr, nodes_cap, bytes_ptr, bytes_cap, out_ptr) = (
            *params
                .first()
                .ok_or_else(|| JitError::CompilationFailed("missing p0".into()))?,
            *params
                .get(1)
                .ok_or_else(|| JitError::CompilationFailed("missing p1".into()))?,
            *params
                .get(2)
                .ok_or_else(|| JitError::CompilationFailed("missing p2".into()))?,
            *params
                .get(3)
                .ok_or_else(|| JitError::CompilationFailed("missing p3".into()))?,
            *params
                .get(4)
                .ok_or_else(|| JitError::CompilationFailed("missing p4".into()))?,
            *params
                .get(5)
                .ok_or_else(|| JitError::CompilationFailed("missing p5".into()))?,
            *params
                .get(6)
                .ok_or_else(|| JitError::CompilationFailed("missing p6".into()))?,
        );

        let bail_block = bcx.create_block();
        let wire_pos_var = bcx.declare_var(types::I64);
        let active_limit_var = bcx.declare_var(types::I64);
        let node_idx_var = bcx.declare_var(types::I64);
        let bytes_pos_var = bcx.declare_var(types::I64);
        let root_idx_var = bcx.declare_var(types::I32);

        let z64 = bcx.ins().iconst(types::I64, 0);
        let none32 = bcx.ins().iconst(types::I32, -1i64);
        bcx.def_var(wire_pos_var, z64);
        bcx.def_var(active_limit_var, src_len);
        bcx.def_var(node_idx_var, z64);
        bcx.def_var(bytes_pos_var, z64);
        bcx.def_var(root_idx_var, none32);

        let ok_ret_block = bcx.create_block();

        // Fast direct-root bypass (W2b `u32×64` and flat fixed-binary roots: zero frame stack).
        if let Some(dfr) = plan.direct_fixed_root {
            if let Some(fops) = plan
                .fixed_seq_fused_ops
                .get(usize::from(dfr.name_table_idx))
            {
                if !fops.is_empty() && fused_seq_is_jit_supported(fops) {
                    let emitted = emit_direct_fixed_parse(
                        &mut bcx,
                        dfr,
                        fops,
                        src_ptr,
                        src_len,
                        nodes_ptr,
                        nodes_cap,
                        bytes_ptr,
                        bytes_cap,
                        wire_pos_var,
                        active_limit_var,
                        node_idx_var,
                        bytes_pos_var,
                        root_idx_var,
                        bail_block,
                    );
                    if emitted {
                        bcx.ins().jump(ok_ret_block, &[]);
                        bcx.seal_block(entry);
                    } else {
                        bcx.ins().jump(bail_block, &[]);
                        bcx.seal_block(entry);
                    }
                } else {
                    bcx.ins().jump(bail_block, &[]);
                    bcx.seal_block(entry);
                }
            } else {
                bcx.ins().jump(bail_block, &[]);
                bcx.seal_block(entry);
            }
        } else {
            emit_general_parse_cfg(
                &mut bcx,
                schema,
                plan,
                src_ptr,
                nodes_ptr,
                nodes_cap,
                bytes_ptr,
                bytes_cap,
                wire_pos_var,
                active_limit_var,
                node_idx_var,
                bytes_pos_var,
                root_idx_var,
                ok_ret_block,
                bail_block,
            )?;
            bcx.seal_block(entry);
        }

        bcx.switch_to_block(ok_ret_block);
        let wn = bcx.use_var(node_idx_var);
        let wb = bcx.use_var(bytes_pos_var);
        let cb = bcx.use_var(wire_pos_var);
        let ridx = bcx.use_var(root_idx_var);
        store_unaligned(&mut bcx, wn, out_ptr, OUT_WRITTEN_NODES);
        store_unaligned(&mut bcx, wb, out_ptr, OUT_WRITTEN_BYTES);
        store_unaligned(&mut bcx, cb, out_ptr, OUT_CONSUMED_BYTES);
        store_unaligned(&mut bcx, ridx, out_ptr, OUT_ROOT_IDX);
        let zero_ret = bcx.ins().iconst(types::I64, 0);
        bcx.ins().return_(&[zero_ret]);
        bcx.seal_block(ok_ret_block);

        bcx.switch_to_block(bail_block);
        let neg1 = bcx.ins().iconst(types::I64, -1);
        bcx.ins().return_(&[neg1]);
        bcx.seal_block(bail_block);

        bcx.finalize(module.target_config());
    }

    module.define_function(func_id, &mut ctx).map_err(|e| {
        let detail = cranelift::codegen::verify_function(&ctx.func, module.isa().flags())
            .err()
            .map(|v| format!("parse verifier: {v}"))
            .unwrap_or_else(|| format!("parse define: {e:?}"));
        JitError::CompilationFailed(detail)
    })?;
    let code = ctx
        .compiled_code()
        .map(|c| c.buffer.data().to_vec())
        .unwrap_or_default();
    module.clear_context(&mut ctx);
    Ok((func_id, code))
}

/// Emits a zero-frame-stack parse body for [`DirectFixedRootPlan`].
#[allow(clippy::too_many_arguments)]
fn emit_direct_fixed_parse(
    bcx: &mut FunctionBuilder<'_>,
    dfr: DirectFixedRootPlan,
    fops: &[FusedAlignedOp],
    src_ptr: Value,
    _src_len: Value,
    nodes_ptr: Value,
    nodes_cap: Value,
    bytes_ptr: Value,
    bytes_cap: Value,
    wire_pos_var: Variable,
    active_limit_var: Variable,
    node_idx_var: Variable,
    bytes_pos_var: Variable,
    root_idx_var: Variable,
    bail_block: Block,
) -> bool {
    let one_ok = bcx
        .ins()
        .icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, nodes_cap, 1);
    let cont = bcx.create_block();
    bcx.ins().brif(one_ok, cont, &[], bail_block, &[]);
    bcx.seal_block(cont);
    bcx.switch_to_block(cont);

    // Initialize root node at index 0.
    let st_nv = bcx.ins().iconst(types::I8, STATE_NO_VALUE);
    let none = bcx.ins().iconst(types::I32, -1i64);
    let z32 = bcx.ins().iconst(types::I32, 0);
    let nf = bcx.ins().iconst(
        types::I32,
        pack_name_flags(u32::from(dfr.root_qname_idx), ARENA_CONTIGUOUS_FLAG_MASK),
    );
    store_unaligned(bcx, st_nv, nodes_ptr, OFF_STATE_TAG);
    store_unaligned(bcx, none, nodes_ptr, OFF_PARENT);
    store_unaligned(bcx, none, nodes_ptr, OFF_FIRST_CHILD);
    store_unaligned(bcx, none, nodes_ptr, OFF_LAST_CHILD);
    store_unaligned(bcx, none, nodes_ptr, OFF_NEXT_SIBLING);
    store_unaligned(bcx, z32, nodes_ptr, OFF_CHILD_COUNT);
    store_unaligned(bcx, nf, nodes_ptr, OFF_NAME_AND_FLAGS);

    let one64 = bcx.ins().iconst(types::I64, 1);
    bcx.def_var(node_idx_var, one64);
    bcx.def_var(root_idx_var, z32);

    emit_parse_fixed_seq(
        bcx,
        fops,
        src_ptr,
        nodes_ptr,
        nodes_cap,
        bytes_ptr,
        bytes_cap,
        wire_pos_var,
        active_limit_var,
        node_idx_var,
        bytes_pos_var,
        z32,
        bail_block,
    )
}

/// Emits the full iterative CFG for a general `LinearBytecodePlan` parse tape.
#[allow(clippy::too_many_arguments)]
fn emit_general_parse_cfg(
    bcx: &mut FunctionBuilder<'_>,
    schema: &SemanticSchema,
    plan: &LinearBytecodePlan,
    src_ptr: Value,
    nodes_ptr: Value,
    nodes_cap: Value,
    bytes_ptr: Value,
    bytes_cap: Value,
    wire_pos_var: Variable,
    active_limit_var: Variable,
    node_idx_var: Variable,
    bytes_pos_var: Variable,
    root_idx_var: Variable,
    ok_ret_block: Block,
    bail_block: Block,
) -> JitResult<()> {
    let ops = &plan.parse_ops;
    let blocks: Vec<Block> = ops.iter().map(|_| bcx.create_block()).collect();
    let Some(&start_blk) = blocks.first() else {
        bcx.ins().jump(bail_block, &[]);
        return Ok(());
    };

    // Frame stack slots: parent_node_idx (u32), saved_limit (u64), frame_end (u64, u64::MAX = none).
    let frame_depth_var = bcx.declare_var(types::I32);
    let z32 = bcx.ins().iconst(types::I32, 0);
    bcx.def_var(frame_depth_var, z32);
    let slot_parent = bcx.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        (MAX_BYTECODE_VM_FRAMES * 4) as u32,
        2,
    ));
    let slot_outer_lim = bcx.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        (MAX_BYTECODE_VM_FRAMES * 8) as u32,
        3,
    ));
    let slot_frame_end = bcx.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        (MAX_BYTECODE_VM_FRAMES * 8) as u32,
        3,
    ));

    // Loop stack slots: remaining_iters (u32) + mode (0=fixed/expr, 1=dot).
    let loop_depth_var = bcx.declare_var(types::I32);
    bcx.def_var(loop_depth_var, z32);
    let slot_loop_rem = bcx.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        (MAX_BYTECODE_VM_LOOPS * 4) as u32,
        2,
    ));
    let slot_loop_is_dot = bcx.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        (MAX_BYTECODE_VM_LOOPS * 4) as u32,
        2,
    ));
    let slot_loop_max = bcx.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        (MAX_BYTECODE_VM_LOOPS * 4) as u32,
        2,
    ));
    let slot_loop_min = bcx.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        (MAX_BYTECODE_VM_LOOPS * 4) as u32,
        2,
    ));
    let slot_loop_done = bcx.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        (MAX_BYTECODE_VM_LOOPS * 4) as u32,
        2,
    ));

    let load_cur_parent = |bcx: &mut FunctionBuilder<'_>| -> Value {
        let d = bcx.use_var(frame_depth_var);
        let is0 = bcx.ins().icmp_imm_s(IntCC::Equal, d, 0);
        let dm1 = bcx.ins().iadd_imm_s(d, -1);
        let base = bcx.ins().stack_addr(types::I64, slot_parent, 0);
        let p = elem_ptr(bcx, base, dm1, 4);
        let has_blk = bcx.create_block();
        let none_blk = bcx.create_block();
        let merge = bcx.create_block();
        bcx.append_block_param(merge, types::I32);
        bcx.ins().brif(is0, none_blk, &[], has_blk, &[]);
        bcx.seal_block(none_blk);
        bcx.seal_block(has_blk);
        bcx.switch_to_block(none_blk);
        let n = bcx.ins().iconst(types::I32, -1i64);
        bcx.ins().jump(merge, &[BlockArg::Value(n)]);
        bcx.switch_to_block(has_blk);
        let v = load_unaligned(bcx, types::I32, p, 0);
        bcx.ins().jump(merge, &[BlockArg::Value(v)]);
        bcx.seal_block(merge);
        bcx.switch_to_block(merge);
        bcx.block_params(merge).first().copied().unwrap_or(n)
    };

    bcx.ins().jump(start_blk, &[]);

    for (pc, op) in ops.iter().enumerate() {
        let Some(&blk) = blocks.get(pc) else {
            continue;
        };
        let next_blk = blocks
            .get(pc.saturating_add(1))
            .copied()
            .unwrap_or(ok_ret_block);
        bcx.switch_to_block(blk);

        match *op {
            ParseOp::EnterComplex {
                term_id,
                qname_idx,
                align_bits,
                leading_skip_bits,
                initiator,
                bit_order,
                expected_bits,
            } => {
                if bit_order != BitOrder::MostSignificantBitFirst
                    || leading_skip_bits % 8 != 0
                    || !align_bits.is_multiple_of(8) && align_bits > 1
                    || expected_bits.is_some_and(|b| b % 8 != 0)
                {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                }
                let lit = if initiator.is_some() {
                    let Some(bytes) = static_ascii_initiator_bytes(schema, term_id) else {
                        bcx.ins().jump(bail_block, &[]);
                        continue;
                    };
                    bytes
                } else {
                    &[]
                };
                if leading_skip_bits > 0 {
                    let wp = bcx.use_var(wire_pos_var);
                    let w2 = bcx.ins().iadd_imm_s(wp, i64::from(leading_skip_bits / 8));
                    let lim = bcx.use_var(active_limit_var);
                    let ok = bcx.ins().icmp(IntCC::UnsignedLessThanOrEqual, w2, lim);
                    let c = bcx.create_block();
                    bcx.ins().brif(ok, c, &[], bail_block, &[]);
                    bcx.seal_block(c);
                    bcx.switch_to_block(c);
                    bcx.def_var(wire_pos_var, w2);
                }
                emit_align_forward(bcx, wire_pos_var, align_bits);
                emit_match_literal(
                    bcx,
                    src_ptr,
                    wire_pos_var,
                    active_limit_var,
                    lit,
                    bail_block,
                );

                // Check frame stack and node capacity.
                let fd = bcx.use_var(frame_depth_var);
                let fd_ok = bcx.ins().icmp_imm_s(
                    IntCC::UnsignedLessThan,
                    fd,
                    MAX_BYTECODE_VM_FRAMES as i64,
                );
                let nidx = bcx.use_var(node_idx_var);
                let n_ok = bcx.ins().icmp(IntCC::UnsignedLessThan, nidx, nodes_cap);
                let ok = bcx.ins().band(fd_ok, n_ok);
                let c = bcx.create_block();
                bcx.ins().brif(ok, c, &[], bail_block, &[]);
                bcx.seal_block(c);
                bcx.switch_to_block(c);

                let outer_lim = bcx.use_var(active_limit_var);
                let new_lim_val = if let Some(ebits) = expected_bits {
                    let wp = bcx.use_var(wire_pos_var);
                    let fe = bcx.ins().iadd_imm_s(wp, i64::from(ebits / 8));
                    let fe_ok = bcx
                        .ins()
                        .icmp(IntCC::UnsignedLessThanOrEqual, fe, outer_lim);
                    let c2 = bcx.create_block();
                    bcx.ins().brif(fe_ok, c2, &[], bail_block, &[]);
                    bcx.seal_block(c2);
                    bcx.switch_to_block(c2);
                    bcx.def_var(active_limit_var, fe);
                    fe
                } else {
                    bcx.ins().iconst(types::I64, -1)
                };

                let parent_idx = load_cur_parent(bcx);
                let new_idx32 = bcx.ins().ireduce(types::I32, nidx);
                let nptr = elem_ptr(bcx, nodes_ptr, nidx, i64::from(NODE_SIZE));
                let st_nv = bcx.ins().iconst(types::I8, STATE_NO_VALUE);
                let none = bcx.ins().iconst(types::I32, -1i64);
                let zero32 = bcx.ins().iconst(types::I32, 0);
                let nf = bcx.ins().iconst(
                    types::I32,
                    pack_name_flags(u32::from(qname_idx), ARENA_CONTIGUOUS_FLAG_MASK),
                );
                store_unaligned(bcx, st_nv, nptr, OFF_STATE_TAG);
                store_unaligned(bcx, parent_idx, nptr, OFF_PARENT);
                store_unaligned(bcx, none, nptr, OFF_FIRST_CHILD);
                store_unaligned(bcx, none, nptr, OFF_LAST_CHILD);
                store_unaligned(bcx, none, nptr, OFF_NEXT_SIBLING);
                store_unaligned(bcx, zero32, nptr, OFF_CHILD_COUNT);
                store_unaligned(bcx, nf, nptr, OFF_NAME_AND_FLAGS);

                // Attach to parent or set root.
                let is_root = bcx.ins().icmp_imm_s(IntCC::Equal, parent_idx, -1i64);
                let r_blk = bcx.create_block();
                let ch_blk = bcx.create_block();
                let after_link = bcx.create_block();
                bcx.ins().brif(is_root, r_blk, &[], ch_blk, &[]);
                bcx.seal_block(r_blk);
                bcx.seal_block(ch_blk);
                bcx.switch_to_block(r_blk);
                bcx.def_var(root_idx_var, new_idx32);
                bcx.ins().jump(after_link, &[]);
                bcx.switch_to_block(ch_blk);
                let one32 = bcx.ins().iconst(types::I32, 1);
                emit_link_child_batch(bcx, nodes_ptr, parent_idx, new_idx32, one32);
                bcx.ins().jump(after_link, &[]);
                bcx.seal_block(after_link);
                bcx.switch_to_block(after_link);

                let nidx_p1 = bcx.ins().iadd_imm_s(nidx, 1);
                bcx.def_var(node_idx_var, nidx_p1);

                // Push frame.
                let p_base = bcx.ins().stack_addr(types::I64, slot_parent, 0);
                let ol_base = bcx.ins().stack_addr(types::I64, slot_outer_lim, 0);
                let fe_base = bcx.ins().stack_addr(types::I64, slot_frame_end, 0);
                let _ep = elem_ptr(bcx, p_base, fd, 4);
                store_unaligned(bcx, new_idx32, _ep, 0);
                let _ep = elem_ptr(bcx, ol_base, fd, 8);
                store_unaligned(bcx, outer_lim, _ep, 0);
                let _ep = elem_ptr(bcx, fe_base, fd, 8);
                store_unaligned(bcx, new_lim_val, _ep, 0);
                let fd_p1 = bcx.ins().iadd_imm_s(fd, 1);
                bcx.def_var(frame_depth_var, fd_p1);
                bcx.ins().jump(next_blk, &[]);
            }
            ParseOp::ExitComplex {
                trailing_skip_bits, ..
            } => {
                if trailing_skip_bits % 8 != 0 {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                }
                let fd = bcx.use_var(frame_depth_var);
                let fd_gt0 = bcx.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, fd, 0);
                let c = bcx.create_block();
                bcx.ins().brif(fd_gt0, c, &[], bail_block, &[]);
                bcx.seal_block(c);
                bcx.switch_to_block(c);

                let fd_m1 = bcx.ins().iadd_imm_s(fd, -1);
                bcx.def_var(frame_depth_var, fd_m1);
                let ol_base = bcx.ins().stack_addr(types::I64, slot_outer_lim, 0);
                let fe_base = bcx.ins().stack_addr(types::I64, slot_frame_end, 0);
                let _ep = elem_ptr(bcx, ol_base, fd_m1, 8);
                let outer_lim = load_unaligned(bcx, types::I64, _ep, 0);
                let _ep = elem_ptr(bcx, fe_base, fd_m1, 8);
                let fe = load_unaligned(bcx, types::I64, _ep, 0);

                let has_fe = bcx.ins().icmp_imm_s(IntCC::NotEqual, fe, -1);
                let fe_blk = bcx.create_block();
                let no_fe_blk = bcx.create_block();
                bcx.ins().brif(has_fe, fe_blk, &[], no_fe_blk, &[]);
                bcx.seal_block(fe_blk);
                bcx.switch_to_block(fe_blk);
                let wp = bcx.use_var(wire_pos_var);
                let ok_fe = bcx.ins().icmp(IntCC::UnsignedLessThanOrEqual, wp, fe);
                let fe_ok_blk = bcx.create_block();
                bcx.ins().brif(ok_fe, fe_ok_blk, &[], bail_block, &[]);
                bcx.seal_block(fe_ok_blk);
                bcx.switch_to_block(fe_ok_blk);
                bcx.def_var(wire_pos_var, fe);
                bcx.def_var(active_limit_var, outer_lim);
                bcx.ins().jump(no_fe_blk, &[]);
                bcx.seal_block(no_fe_blk);
                bcx.switch_to_block(no_fe_blk);

                if trailing_skip_bits > 0 {
                    let wp2 = bcx.use_var(wire_pos_var);
                    let w3 = bcx.ins().iadd_imm_s(wp2, i64::from(trailing_skip_bits / 8));
                    let lim = bcx.use_var(active_limit_var);
                    let ok = bcx.ins().icmp(IntCC::UnsignedLessThanOrEqual, w3, lim);
                    let c2 = bcx.create_block();
                    bcx.ins().brif(ok, c2, &[], bail_block, &[]);
                    bcx.seal_block(c2);
                    bcx.switch_to_block(c2);
                    bcx.def_var(wire_pos_var, w3);
                }
                bcx.ins().jump(next_blk, &[]);
            }
            ParseOp::ApplyFraming {
                align_bits,
                skip_bits,
                bit_order,
            } => {
                if bit_order != BitOrder::MostSignificantBitFirst || skip_bits % 8 != 0 {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                }
                emit_align_forward(bcx, wire_pos_var, align_bits);
                if skip_bits > 0 {
                    let wp = bcx.use_var(wire_pos_var);
                    let w2 = bcx.ins().iadd_imm_s(wp, i64::from(skip_bits / 8));
                    let lim = bcx.use_var(active_limit_var);
                    let ok = bcx.ins().icmp(IntCC::UnsignedLessThanOrEqual, w2, lim);
                    let c = bcx.create_block();
                    bcx.ins().brif(ok, c, &[], bail_block, &[]);
                    bcx.seal_block(c);
                    bcx.switch_to_block(c);
                    bcx.def_var(wire_pos_var, w2);
                }
                bcx.ins().jump(next_blk, &[]);
            }
            ParseOp::ConsumeInitiator { term_id, .. } => {
                let Some(lit) = static_ascii_initiator_bytes(schema, term_id) else {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                };
                emit_match_literal(
                    bcx,
                    src_ptr,
                    wire_pos_var,
                    active_limit_var,
                    lit,
                    bail_block,
                );
                bcx.ins().jump(next_blk, &[]);
            }
            ParseOp::RunFixedBinarySeq { name_table_idx, .. } => {
                let Some(fops) = plan.fixed_seq_fused_ops.get(usize::from(name_table_idx)) else {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                };
                let parent_idx = load_cur_parent(bcx);
                if fops.is_empty()
                    || !emit_parse_fixed_seq(
                        bcx,
                        fops,
                        src_ptr,
                        nodes_ptr,
                        nodes_cap,
                        bytes_ptr,
                        bytes_cap,
                        wire_pos_var,
                        active_limit_var,
                        node_idx_var,
                        bytes_pos_var,
                        parent_idx,
                        bail_block,
                    )
                {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                }
                bcx.ins().jump(next_blk, &[]);
            }
            ParseOp::ParseSimpleElement { term_id, qname_idx } => {
                let Some((op, byte_len)) = classify_aligned_simple_term(schema, term_id) else {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                };
                let wp = bcx.use_var(wire_pos_var);
                let wend = bcx.ins().iadd_imm_s(wp, i64::from(byte_len));
                let lim = bcx.use_var(active_limit_var);
                let nidx = bcx.use_var(node_idx_var);
                let w_ok = bcx.ins().icmp(IntCC::UnsignedLessThanOrEqual, wend, lim);
                let n_ok = bcx.ins().icmp(IntCC::UnsignedLessThan, nidx, nodes_cap);
                let ok = bcx.ins().band(w_ok, n_ok);
                let c = bcx.create_block();
                bcx.ins().brif(ok, c, &[], bail_block, &[]);
                bcx.seal_block(c);
                bcx.switch_to_block(c);

                let parent_idx = load_cur_parent(bcx);
                let nptr = elem_ptr(bcx, nodes_ptr, nidx, i64::from(NODE_SIZE));
                let none32 = bcx.ins().iconst(types::I32, -1i64);
                emit_store_leaf_header(bcx, nptr, parent_idx, none32, u32::from(qname_idx));
                let wptr = bcx.ins().iadd(src_ptr, wp);
                if !emit_decode_aligned_scalar(
                    bcx,
                    op,
                    byte_len,
                    wptr,
                    nptr,
                    bytes_ptr,
                    bytes_cap,
                    bytes_pos_var,
                    bail_block,
                ) {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                }
                let nidx32 = bcx.ins().ireduce(types::I32, nidx);
                let one32 = bcx.ins().iconst(types::I32, 1);
                emit_link_child_batch(bcx, nodes_ptr, parent_idx, nidx32, one32);
                bcx.def_var(wire_pos_var, wend);
                let _dv = bcx.ins().iadd_imm_s(nidx, 1);
                bcx.def_var(node_idx_var, _dv);
                bcx.ins().jump(next_blk, &[]);
            }
            ParseOp::ChoiceLookAhead {
                choice_term_id: _,
                table_idx,
            } => {
                let Some(tbl) = plan.lookahead_tables.get(usize::from(table_idx)) else {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                };
                let Some(spec) = tbl.spec.as_ref() else {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                };
                let la = &spec.lookahead;
                if la.offset_bits % 8 != 0
                    || la.bit_order != BitOrder::MostSignificantBitFirst
                    || !matches!(la.bit_count, 8 | 16 | 32 | 64)
                {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                }
                let la_off = (la.offset_bits / 8) as i64;
                let la_len = i64::from(la.bit_count / 8);
                let wp = bcx.use_var(wire_pos_var);
                let la_end = bcx.ins().iadd_imm_s(wp, la_off.saturating_add(la_len));
                let lim = bcx.use_var(active_limit_var);
                let ok = bcx.ins().icmp(IntCC::UnsignedLessThanOrEqual, la_end, lim);
                let c = bcx.create_block();
                bcx.ins().brif(ok, c, &[], bail_block, &[]);
                bcx.seal_block(c);
                bcx.switch_to_block(c);

                let la_base = bcx.ins().iadd(src_ptr, wp);
                let la_ptr = bcx.ins().iadd_imm_s(la_base, la_off);
                let be = la.byte_order == ByteOrder::BigEndian;
                let key = match la.bit_count {
                    8 => {
                        let r = load_unaligned(bcx, types::I8, la_ptr, 0);
                        bcx.ins().uextend(types::I64, r)
                    }
                    16 => {
                        let r = load_unaligned(bcx, types::I16, la_ptr, 0);
                        let sw = maybe_bswap(bcx, r, be);
                        bcx.ins().uextend(types::I64, sw)
                    }
                    32 => {
                        let r = load_unaligned(bcx, types::I32, la_ptr, 0);
                        let sw = maybe_bswap(bcx, r, be);
                        bcx.ins().uextend(types::I64, sw)
                    }
                    _ => {
                        let r = load_unaligned(bcx, types::I64, la_ptr, 0);
                        maybe_bswap(bcx, r, be)
                    }
                };

                // Collect `(tag_value, target_block)` pairs from `byte_lut` or `int_keys`.
                let mut pairs: Vec<(u64, Block)> = Vec::new();
                if let Some(lut) = tbl.entries.first().and(la.byte_lut.as_ref()) {
                    for (tag, opt_bid) in lut.iter().enumerate() {
                        if let Some(bid) = opt_bid {
                            if let Some(ent) = tbl.entries.iter().find(|e| e.branch_id == *bid) {
                                if let Some(&tb) = blocks.get(ent.target_pc as usize) {
                                    pairs.push((tag as u64, tb));
                                }
                            }
                        }
                    }
                } else {
                    for &(k, bid) in &la.int_keys {
                        if let Some(ent) = tbl.entries.iter().find(|e| e.branch_id == bid) {
                            if let Some(&tb) = blocks.get(ent.target_pc as usize) {
                                pairs.push((k, tb));
                            }
                        }
                    }
                }
                if pairs.is_empty() {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                }
                // Linear compare chain for small choice sets (4–8 branches = ~2 cycles predicted).
                for (k, tb) in pairs {
                    let eq = bcx.ins().icmp_imm_s(IntCC::Equal, key, k as i64);
                    let nxt = bcx.create_block();
                    bcx.ins().brif(eq, tb, &[], nxt, &[]);
                    bcx.seal_block(nxt);
                    bcx.switch_to_block(nxt);
                }
                bcx.ins().jump(bail_block, &[]);
            }
            ParseOp::LoopFixedBegin { count, end_pc } => {
                let Some(&end_blk) = blocks.get(end_pc as usize) else {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                };
                if count == 0 {
                    bcx.ins().jump(end_blk, &[]);
                    continue;
                }
                let ld = bcx.use_var(loop_depth_var);
                let ld_ok =
                    bcx.ins()
                        .icmp_imm_s(IntCC::UnsignedLessThan, ld, MAX_BYTECODE_VM_LOOPS as i64);
                let c = bcx.create_block();
                bcx.ins().brif(ld_ok, c, &[], bail_block, &[]);
                bcx.seal_block(c);
                bcx.switch_to_block(c);
                let rem_v = bcx
                    .ins()
                    .iconst(types::I32, i64::from(count.saturating_sub(1)));
                let z0 = bcx.ins().iconst(types::I32, 0);
                let _ep = slot_elem_ptr(bcx, slot_loop_rem, ld, 4);
                store_unaligned(bcx, rem_v, _ep, 0);
                let _ep = slot_elem_ptr(bcx, slot_loop_is_dot, ld, 4);
                store_unaligned(bcx, z0, _ep, 0);
                let _dv = bcx.ins().iadd_imm_s(ld, 1);
                bcx.def_var(loop_depth_var, _dv);
                bcx.ins().jump(next_blk, &[]);
            }
            ParseOp::LoopExprBegin { term_id, end_pc } => {
                let Some(&end_blk) = blocks.get(end_pc as usize) else {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                };
                let Some(sib_qname) = resolve_sibling_count_qname_idx(schema, plan, term_id) else {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                };
                let parent_idx = load_cur_parent(bcx);
                let count32 =
                    emit_read_sibling_u32(bcx, nodes_ptr, parent_idx, sib_qname, bail_block);
                let is_zero = bcx.ins().icmp_imm_s(IntCC::Equal, count32, 0);
                let enter_blk = bcx.create_block();
                bcx.ins().brif(is_zero, end_blk, &[], enter_blk, &[]);
                bcx.seal_block(enter_blk);
                bcx.switch_to_block(enter_blk);

                let ld = bcx.use_var(loop_depth_var);
                let ld_ok =
                    bcx.ins()
                        .icmp_imm_s(IntCC::UnsignedLessThan, ld, MAX_BYTECODE_VM_LOOPS as i64);
                let c = bcx.create_block();
                bcx.ins().brif(ld_ok, c, &[], bail_block, &[]);
                bcx.seal_block(c);
                bcx.switch_to_block(c);
                let rem_v = bcx.ins().iadd_imm_s(count32, -1);
                let z0 = bcx.ins().iconst(types::I32, 0);
                let _ep = slot_elem_ptr(bcx, slot_loop_rem, ld, 4);
                store_unaligned(bcx, rem_v, _ep, 0);
                let _ep = slot_elem_ptr(bcx, slot_loop_is_dot, ld, 4);
                store_unaligned(bcx, z0, _ep, 0);
                let _dv = bcx.ins().iadd_imm_s(ld, 1);
                bcx.def_var(loop_depth_var, _dv);
                bcx.ins().jump(next_blk, &[]);
            }
            ParseOp::LoopDotPatternBegin {
                min_occurs,
                max_occurs,
                end_pc,
                ..
            } => {
                let Some(&end_blk) = blocks.get(end_pc as usize) else {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                };
                let empty_target = if min_occurs > 0 { bail_block } else { end_blk };
                let wp = bcx.use_var(wire_pos_var);
                let lim = bcx.use_var(active_limit_var);
                let has_more = bcx.ins().icmp(IntCC::UnsignedLessThan, wp, lim);
                let enter_blk = bcx.create_block();
                bcx.ins().brif(has_more, enter_blk, &[], empty_target, &[]);
                bcx.seal_block(enter_blk);
                bcx.switch_to_block(enter_blk);

                let ld = bcx.use_var(loop_depth_var);
                let ld_ok =
                    bcx.ins()
                        .icmp_imm_s(IntCC::UnsignedLessThan, ld, MAX_BYTECODE_VM_LOOPS as i64);
                let c = bcx.create_block();
                bcx.ins().brif(ld_ok, c, &[], bail_block, &[]);
                bcx.seal_block(c);
                bcx.switch_to_block(c);
                let one32 = bcx.ins().iconst(types::I32, 1);
                let min32 = bcx.ins().iconst(types::I32, i64::from(min_occurs));
                let max32 = bcx
                    .ins()
                    .iconst(types::I32, i64::from(max_occurs.unwrap_or(u32::MAX)));
                let _ep = slot_elem_ptr(bcx, slot_loop_is_dot, ld, 4);
                store_unaligned(bcx, one32, _ep, 0);
                let _ep = slot_elem_ptr(bcx, slot_loop_min, ld, 4);
                store_unaligned(bcx, min32, _ep, 0);
                let _ep = slot_elem_ptr(bcx, slot_loop_max, ld, 4);
                store_unaligned(bcx, max32, _ep, 0);
                let _ep = slot_elem_ptr(bcx, slot_loop_done, ld, 4);
                store_unaligned(bcx, one32, _ep, 0);
                let _dv = bcx.ins().iadd_imm_s(ld, 1);
                bcx.def_var(loop_depth_var, _dv);
                bcx.ins().jump(next_blk, &[]);
            }
            ParseOp::LoopEnd { begin_pc } => {
                // Jump back to `begin_pc + 1` while loop continues.
                let Some(&body_blk) = blocks.get(begin_pc.saturating_add(1) as usize) else {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                };
                let ld = bcx.use_var(loop_depth_var);
                let ld_gt0 = bcx.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, ld, 0);
                let c = bcx.create_block();
                bcx.ins().brif(ld_gt0, c, &[], bail_block, &[]);
                bcx.seal_block(c);
                bcx.switch_to_block(c);
                let lm1 = bcx.ins().iadd_imm_s(ld, -1);
                let _ep = slot_elem_ptr(bcx, slot_loop_is_dot, lm1, 4);
                let is_dot = load_unaligned(bcx, types::I32, _ep, 0);
                let dot_blk = bcx.create_block();
                let cnt_blk = bcx.create_block();
                let pop_blk = bcx.create_block();
                let dot_flag = bcx.ins().icmp_imm_s(IntCC::NotEqual, is_dot, 0);
                bcx.ins().brif(dot_flag, dot_blk, &[], cnt_blk, &[]);
                bcx.seal_block(dot_blk);
                bcx.seal_block(cnt_blk);

                // Dot-pattern continuation: check `wire_pos < active_limit && done < max_occurs`.
                bcx.switch_to_block(dot_blk);
                let done_p = slot_elem_ptr(bcx, slot_loop_done, lm1, 4);
                let max_p = slot_elem_ptr(bcx, slot_loop_max, lm1, 4);
                let done_v = load_unaligned(bcx, types::I32, done_p, 0);
                let max_v = load_unaligned(bcx, types::I32, max_p, 0);
                let wp = bcx.use_var(wire_pos_var);
                let lim = bcx.use_var(active_limit_var);
                let d1 = bcx.ins().icmp(IntCC::UnsignedLessThan, wp, lim);
                let d2 = bcx.ins().icmp(IntCC::UnsignedLessThan, done_v, max_v);
                let cont_dot = bcx.ins().band(d1, d2);
                let inc_blk = bcx.create_block();
                let dot_exit_blk = bcx.create_block();
                bcx.ins().brif(cont_dot, inc_blk, &[], dot_exit_blk, &[]);
                bcx.seal_block(inc_blk);
                bcx.switch_to_block(inc_blk);
                let _sv = bcx.ins().iadd_imm_s(done_v, 1);
                store_unaligned(bcx, _sv, done_p, 0);
                bcx.ins().jump(body_blk, &[]);
                bcx.seal_block(dot_exit_blk);
                bcx.switch_to_block(dot_exit_blk);
                let min_p = slot_elem_ptr(bcx, slot_loop_min, lm1, 4);
                let min_v = load_unaligned(bcx, types::I32, min_p, 0);
                let min_ok = bcx
                    .ins()
                    .icmp(IntCC::UnsignedGreaterThanOrEqual, done_v, min_v);
                bcx.ins().brif(min_ok, pop_blk, &[], bail_block, &[]);

                // Counted continuation: check `rem > 0`.
                bcx.switch_to_block(cnt_blk);
                let rem_p = slot_elem_ptr(bcx, slot_loop_rem, lm1, 4);
                let rem_v = load_unaligned(bcx, types::I32, rem_p, 0);
                let cont_cnt = bcx.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, rem_v, 0);
                let dec_blk = bcx.create_block();
                bcx.ins().brif(cont_cnt, dec_blk, &[], pop_blk, &[]);
                bcx.seal_block(dec_blk);
                bcx.switch_to_block(dec_blk);
                let _sv = bcx.ins().iadd_imm_s(rem_v, -1);
                store_unaligned(bcx, _sv, rem_p, 0);
                bcx.ins().jump(body_blk, &[]);

                bcx.seal_block(pop_blk);
                bcx.switch_to_block(pop_blk);
                bcx.def_var(loop_depth_var, lm1);
                bcx.ins().jump(next_blk, &[]);
            }
            ParseOp::Jump(target) => {
                let tb = blocks.get(target as usize).copied().unwrap_or(bail_block);
                bcx.ins().jump(tb, &[]);
            }
            ParseOp::Halt => {
                bcx.ins().jump(ok_ret_block, &[]);
            }
            _ => {
                // Bail out cleanly to bytecode VM on any unsupported instruction (per-branch).
                bcx.ins().jump(bail_block, &[]);
            }
        }
    }

    for blk in blocks {
        bcx.seal_block(blk);
    }
    Ok(())
}

/// Scans `parent_idx`'s direct children for the last child matching `target_qname` and extracts
/// its unsigned integer value as `I32` (for `{ ../count }`). Bails out if missing/invalid.
fn emit_read_sibling_u32(
    bcx: &mut FunctionBuilder<'_>,
    nodes_ptr: Value,
    parent_idx: Value,
    target_qname: u32,
    bail_block: Block,
) -> Value {
    let p_ptr = elem_ptr(bcx, nodes_ptr, parent_idx, i64::from(NODE_SIZE));
    let cur_var = bcx.declare_var(types::I32);
    let found_var = bcx.declare_var(types::I32);
    let has_found_var = bcx.declare_var(types::I8);
    let fc = load_unaligned(bcx, types::I32, p_ptr, OFF_FIRST_CHILD);
    let z32 = bcx.ins().iconst(types::I32, 0);
    let z8 = bcx.ins().iconst(types::I8, 0);
    let o8 = bcx.ins().iconst(types::I8, 1);
    bcx.def_var(cur_var, fc);
    bcx.def_var(found_var, z32);
    bcx.def_var(has_found_var, z8);

    let hdr = bcx.create_block();
    let body = bcx.create_block();
    let done = bcx.create_block();
    bcx.ins().jump(hdr, &[]);
    bcx.switch_to_block(hdr);
    let cur = bcx.use_var(cur_var);
    let more = bcx.ins().icmp_imm_s(IntCC::NotEqual, cur, -1i64);
    bcx.ins().brif(more, body, &[], done, &[]);
    bcx.switch_to_block(body);
    let cptr = elem_ptr(bcx, nodes_ptr, cur, i64::from(NODE_SIZE));
    let nf = load_unaligned(bcx, types::I32, cptr, OFF_NAME_AND_FLAGS);
    let nid = bcx.ins().band_imm_s(nf, 0x00FF_FFFF);
    let eq = bcx
        .ins()
        .icmp_imm_s(IntCC::Equal, nid, i64::from(target_qname));
    let nxt_sib = load_unaligned(bcx, types::I32, cptr, OFF_NEXT_SIBLING);
    let match_blk = bcx.create_block();
    let step_blk = bcx.create_block();
    bcx.ins().brif(eq, match_blk, &[], step_blk, &[]);
    bcx.seal_block(match_blk);
    bcx.switch_to_block(match_blk);
    bcx.def_var(found_var, cur);
    bcx.def_var(has_found_var, o8);
    bcx.ins().jump(step_blk, &[]);
    bcx.seal_block(step_blk);
    bcx.switch_to_block(step_blk);
    bcx.def_var(cur_var, nxt_sib);
    bcx.ins().jump(hdr, &[]);
    bcx.seal_block(hdr);
    bcx.seal_block(body);
    bcx.seal_block(done);
    bcx.switch_to_block(done);

    let hf = bcx.use_var(has_found_var);
    let ok_f = bcx.ins().icmp_imm_s(IntCC::NotEqual, hf, 0);
    let ext_blk = bcx.create_block();
    bcx.ins().brif(ok_f, ext_blk, &[], bail_block, &[]);
    bcx.seal_block(ext_blk);
    bcx.switch_to_block(ext_blk);

    let fidx = bcx.use_var(found_var);
    let fptr = elem_ptr(bcx, nodes_ptr, fidx, i64::from(NODE_SIZE));
    let stag = load_unaligned(bcx, types::I8, fptr, OFF_STATE_TAG);
    let vtag = load_unaligned(bcx, types::I8, fptr, OFF_VAL_TAG);
    let ok_s = bcx.ins().icmp_imm_s(IntCC::Equal, stag, STATE_VALUE);
    let ok_s_blk = bcx.create_block();
    bcx.ins().brif(ok_s, ok_s_blk, &[], bail_block, &[]);
    bcx.seal_block(ok_s_blk);
    bcx.switch_to_block(ok_s_blk);

    let is_u8 = bcx.ins().icmp_imm_s(IntCC::Equal, vtag, VAL_UBYTE);
    let is_u16 = bcx.ins().icmp_imm_s(IntCC::Equal, vtag, VAL_USHORT);
    let is_u32 = bcx.ins().icmp_imm_s(IntCC::Equal, vtag, VAL_UINT);
    let b_u8 = bcx.create_block();
    let b_c1 = bcx.create_block();
    let b_u16 = bcx.create_block();
    let b_c2 = bcx.create_block();
    let b_u32 = bcx.create_block();
    let merge = bcx.create_block();
    bcx.append_block_param(merge, types::I32);

    bcx.ins().brif(is_u8, b_u8, &[], b_c1, &[]);
    bcx.seal_block(b_u8);
    bcx.seal_block(b_c1);
    bcx.switch_to_block(b_u8);
    let raw8 = load_unaligned(bcx, types::I8, fptr, OFF_VAL_PAYLOAD);
    let v8 = bcx.ins().uextend(types::I32, raw8);
    bcx.ins().jump(merge, &[BlockArg::Value(v8)]);

    bcx.switch_to_block(b_c1);
    bcx.ins().brif(is_u16, b_u16, &[], b_c2, &[]);
    bcx.seal_block(b_u16);
    bcx.seal_block(b_c2);
    bcx.switch_to_block(b_u16);
    let raw16 = load_unaligned(bcx, types::I16, fptr, OFF_VAL_PAYLOAD);
    let v16 = bcx.ins().uextend(types::I32, raw16);
    bcx.ins().jump(merge, &[BlockArg::Value(v16)]);

    bcx.switch_to_block(b_c2);
    bcx.ins().brif(is_u32, b_u32, &[], bail_block, &[]);
    bcx.seal_block(b_u32);
    bcx.switch_to_block(b_u32);
    let v32 = load_unaligned(bcx, types::I32, fptr, OFF_VAL_PAYLOAD);
    bcx.ins().jump(merge, &[BlockArg::Value(v32)]);

    bcx.seal_block(merge);
    bcx.switch_to_block(merge);
    bcx.block_params(merge).first().copied().unwrap_or(z32)
}

/// Counts direct children of `parent_idx` matching `target_qname` (for `fn:count(../item)` OVC).
fn emit_count_children(
    bcx: &mut FunctionBuilder<'_>,
    nodes_ptr: Value,
    parent_idx: Value,
    target_qname: u32,
) -> Value {
    let p_ptr = elem_ptr(bcx, nodes_ptr, parent_idx, i64::from(NODE_SIZE));
    let cur_var = bcx.declare_var(types::I32);
    let cnt_var = bcx.declare_var(types::I32);
    let fc = load_unaligned(bcx, types::I32, p_ptr, OFF_FIRST_CHILD);
    let z32 = bcx.ins().iconst(types::I32, 0);
    bcx.def_var(cur_var, fc);
    bcx.def_var(cnt_var, z32);

    let hdr = bcx.create_block();
    let body = bcx.create_block();
    let done = bcx.create_block();
    bcx.ins().jump(hdr, &[]);
    bcx.switch_to_block(hdr);
    let cur = bcx.use_var(cur_var);
    let more = bcx.ins().icmp_imm_s(IntCC::NotEqual, cur, -1i64);
    bcx.ins().brif(more, body, &[], done, &[]);
    bcx.switch_to_block(body);
    let cptr = elem_ptr(bcx, nodes_ptr, cur, i64::from(NODE_SIZE));
    let nf = load_unaligned(bcx, types::I32, cptr, OFF_NAME_AND_FLAGS);
    let nid = bcx.ins().band_imm_s(nf, 0x00FF_FFFF);
    let eq = bcx
        .ins()
        .icmp_imm_s(IntCC::Equal, nid, i64::from(target_qname));
    let old_cnt = bcx.use_var(cnt_var);
    let inc = bcx.ins().iadd_imm_s(old_cnt, 1);
    let next_cnt = bcx.ins().select(eq, inc, old_cnt);
    bcx.def_var(cnt_var, next_cnt);
    let nxt = load_unaligned(bcx, types::I32, cptr, OFF_NEXT_SIBLING);
    bcx.def_var(cur_var, nxt);
    bcx.ins().jump(hdr, &[]);
    bcx.seal_block(hdr);
    bcx.seal_block(body);
    bcx.seal_block(done);
    bcx.switch_to_block(done);
    bcx.use_var(cnt_var)
}

/// Compiles the unparse entry point into `module` and returns `(func_id, machine_code)`.
fn compile_unparse_fn(
    module: &mut JITModule,
    schema: &SemanticSchema,
    plan: &LinearBytecodePlan,
) -> JitResult<(cranelift_module::FuncId, Vec<u8>)> {
    let ptr_type = module.target_config().pointer_type();
    let sig = build_unparse_signature(ptr_type, module.isa().default_call_conv());
    let func_id = module
        .declare_function("dfdl_jit_linear_unparse", Linkage::Local, &sig)
        .map_err(|e| JitError::CompilationFailed(e.to_string()))?;
    let mut ctx = module.make_context();
    ctx.func.signature = sig;
    let mut fctx = FunctionBuilderContext::new();

    {
        let mut bcx = FunctionBuilder::new(&mut ctx.func, &mut fctx);
        let entry = bcx.create_block();
        bcx.append_block_params_for_function_params(entry);
        bcx.switch_to_block(entry);
        let params: Vec<Value> = bcx.block_params(entry).to_vec();
        let (nodes_ptr, nodes_len, bytes_ptr, bytes_len, root_idx, out_ptr, out_cap) = (
            *params
                .first()
                .ok_or_else(|| JitError::CompilationFailed("missing p0".into()))?,
            *params
                .get(1)
                .ok_or_else(|| JitError::CompilationFailed("missing p1".into()))?,
            *params
                .get(2)
                .ok_or_else(|| JitError::CompilationFailed("missing p2".into()))?,
            *params
                .get(3)
                .ok_or_else(|| JitError::CompilationFailed("missing p3".into()))?,
            *params
                .get(4)
                .ok_or_else(|| JitError::CompilationFailed("missing p4".into()))?,
            *params
                .get(5)
                .ok_or_else(|| JitError::CompilationFailed("missing p5".into()))?,
            *params
                .get(6)
                .ok_or_else(|| JitError::CompilationFailed("missing p6".into()))?,
        );

        let bail_block = bcx.create_block();
        let ok_ret_block = bcx.create_block();
        let out_pos_var = bcx.declare_var(types::I64);
        let cur_child_var = bcx.declare_var(types::I32);
        let child_end_var = bcx.declare_var(types::I32);
        let z64 = bcx.ins().iconst(types::I64, 0);
        let none32 = bcx.ins().iconst(types::I32, -1i64);
        bcx.def_var(out_pos_var, z64);
        bcx.def_var(cur_child_var, root_idx);
        bcx.def_var(child_end_var, none32);

        if let Some(dfr) = plan.direct_fixed_root {
            if let Some(fops) = plan
                .fixed_seq_fused_ops
                .get(usize::from(dfr.name_table_idx))
            {
                if !fops.is_empty() && fused_seq_is_jit_supported(fops) {
                    let r64 = bcx.ins().uextend(types::I64, root_idx);
                    let r_ok = bcx.ins().icmp(IntCC::UnsignedLessThan, r64, nodes_len);
                    let c = bcx.create_block();
                    bcx.ins().brif(r_ok, c, &[], bail_block, &[]);
                    bcx.seal_block(c);
                    bcx.switch_to_block(c);
                    let rptr = elem_ptr(&mut bcx, nodes_ptr, r64, i64::from(NODE_SIZE));
                    let nf = load_unaligned(&mut bcx, types::I32, rptr, OFF_NAME_AND_FLAGS);
                    let nid = bcx.ins().band_imm_s(nf, 0x00FF_FFFF);
                    let fc = load_unaligned(&mut bcx, types::I32, rptr, OFF_FIRST_CHILD);
                    let cc = load_unaligned(&mut bcx, types::I32, rptr, OFF_CHILD_COUNT);
                    let contig_bits = bcx
                        .ins()
                        .band_imm_s(nf, i64::from(ARENA_CONTIGUOUS_FLAG_MASK));
                    let is_contig = bcx.ins().icmp_imm_s(IntCC::NotEqual, contig_bits, 0);
                    let name_ok =
                        bcx.ins()
                            .icmp_imm_s(IntCC::Equal, nid, i64::from(dfr.root_qname_idx));
                    let total_occs: i64 = fops.iter().map(|f| i64::from(f.repeat_count)).sum();
                    let cc_ok = bcx.ins().icmp_imm_s(IntCC::Equal, cc, total_occs);
                    let fc64 = bcx.ins().uextend(types::I64, fc);
                    let c_end64 = bcx.ins().iadd_imm_s(fc64, total_occs);
                    let b_ok = bcx
                        .ins()
                        .icmp(IntCC::UnsignedLessThanOrEqual, c_end64, nodes_len);
                    let ok1 = bcx.ins().band(is_contig, name_ok);
                    let ok2 = bcx.ins().band(cc_ok, b_ok);
                    let ok = bcx.ins().band(ok1, ok2);
                    let c2 = bcx.create_block();
                    bcx.ins().brif(ok, c2, &[], bail_block, &[]);
                    bcx.seal_block(c2);
                    bcx.switch_to_block(c2);
                    bcx.def_var(cur_child_var, fc);
                    let c_end32 = bcx.ins().iadd(fc, cc);
                    bcx.def_var(child_end_var, c_end32);
                    let ok_seq = emit_unparse_fixed_seq(
                        &mut bcx,
                        fops,
                        nodes_ptr,
                        bytes_ptr,
                        bytes_len,
                        out_ptr,
                        out_cap,
                        out_pos_var,
                        cur_child_var,
                        child_end_var,
                        bail_block,
                    );
                    if ok_seq {
                        bcx.ins().jump(ok_ret_block, &[]);
                    } else {
                        bcx.ins().jump(bail_block, &[]);
                    }
                    bcx.seal_block(entry);
                } else {
                    bcx.ins().jump(bail_block, &[]);
                    bcx.seal_block(entry);
                }
            } else {
                bcx.ins().jump(bail_block, &[]);
                bcx.seal_block(entry);
            }
        } else {
            emit_general_unparse_cfg(
                &mut bcx,
                schema,
                plan,
                nodes_ptr,
                nodes_len,
                bytes_ptr,
                bytes_len,
                out_ptr,
                out_cap,
                out_pos_var,
                cur_child_var,
                child_end_var,
                ok_ret_block,
                bail_block,
            )?;
            bcx.seal_block(entry);
        }

        bcx.switch_to_block(ok_ret_block);
        let written = bcx.use_var(out_pos_var);
        bcx.ins().return_(&[written]);
        bcx.seal_block(ok_ret_block);

        bcx.switch_to_block(bail_block);
        let neg1 = bcx.ins().iconst(types::I64, -1);
        bcx.ins().return_(&[neg1]);
        bcx.seal_block(bail_block);

        bcx.finalize(module.target_config());
    }

    module.define_function(func_id, &mut ctx).map_err(|e| {
        let detail = cranelift::codegen::verify_function(&ctx.func, module.isa().flags())
            .err()
            .map(|v| format!("unparse verifier: {v}"))
            .unwrap_or_else(|| format!("unparse define: {e:?}"));
        JitError::CompilationFailed(detail)
    })?;
    let code = ctx
        .compiled_code()
        .map(|c| c.buffer.data().to_vec())
        .unwrap_or_default();
    module.clear_context(&mut ctx);
    Ok((func_id, code))
}

/// Emits the full iterative CFG for a general `LinearBytecodePlan` unparse tape.
#[allow(clippy::too_many_arguments)]
fn emit_general_unparse_cfg(
    bcx: &mut FunctionBuilder<'_>,
    schema: &SemanticSchema,
    plan: &LinearBytecodePlan,
    nodes_ptr: Value,
    nodes_len: Value,
    bytes_ptr: Value,
    bytes_len: Value,
    out_ptr: Value,
    out_cap: Value,
    out_pos_var: Variable,
    cur_child_var: Variable,
    child_end_var: Variable,
    ok_ret_block: Block,
    bail_block: Block,
) -> JitResult<()> {
    let ops = &plan.unparse_ops;
    let blocks: Vec<Block> = ops.iter().map(|_| bcx.create_block()).collect();
    let Some(&start_blk) = blocks.first() else {
        bcx.ins().jump(bail_block, &[]);
        return Ok(());
    };

    let frame_depth_var = bcx.declare_var(types::I32);
    let z32 = bcx.ins().iconst(types::I32, 0);
    bcx.def_var(frame_depth_var, z32);
    let slot_saved_next = bcx.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        (MAX_BYTECODE_VM_FRAMES * 4) as u32,
        2,
    ));
    let slot_saved_end = bcx.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        (MAX_BYTECODE_VM_FRAMES * 4) as u32,
        2,
    ));
    let slot_parent = bcx.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        (MAX_BYTECODE_VM_FRAMES * 4) as u32,
        2,
    ));
    let slot_frame_end = bcx.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        (MAX_BYTECODE_VM_FRAMES * 8) as u32,
        3,
    ));

    let loop_depth_var = bcx.declare_var(types::I32);
    bcx.def_var(loop_depth_var, z32);
    let slot_loop_rem = bcx.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        (MAX_BYTECODE_VM_LOOPS * 4) as u32,
        2,
    ));
    let slot_loop_qname = bcx.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        (MAX_BYTECODE_VM_LOOPS * 4) as u32,
        2,
    ));
    let slot_loop_mode = bcx.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        (MAX_BYTECODE_VM_LOOPS * 4) as u32,
        2,
    ));

    // Pre-build a helper returning the next child node ID and advancing `cur_child_var`.
    let load_next_child_match = |bcx: &mut FunctionBuilder<'_>, qname_idx: u16| -> Value {
        let cc = bcx.use_var(cur_child_var);
        let ce = bcx.use_var(child_end_var);
        let has_node = bcx.ins().icmp_imm_s(IntCC::NotEqual, cc, -1i64);
        let is_contig = bcx.ins().icmp_imm_s(IntCC::NotEqual, ce, -1i64);
        let c_in_rng = bcx.ins().icmp(IntCC::UnsignedLessThan, cc, ce);
        let not_contig = bcx.ins().bnot(is_contig);
        let non_contig_ok = bcx.ins().band(not_contig, has_node);
        let contig_ok = bcx.ins().band(is_contig, c_in_rng);
        let ok_any = bcx.ins().bor(non_contig_ok, contig_ok);
        let b_check = bcx.create_block();
        bcx.ins().brif(ok_any, b_check, &[], bail_block, &[]);
        bcx.seal_block(b_check);
        bcx.switch_to_block(b_check);
        let cc64 = bcx.ins().uextend(types::I64, cc);
        let in_bounds = bcx.ins().icmp(IntCC::UnsignedLessThan, cc64, nodes_len);
        let b_load = bcx.create_block();
        bcx.ins().brif(in_bounds, b_load, &[], bail_block, &[]);
        bcx.seal_block(b_load);
        bcx.switch_to_block(b_load);
        let nptr = elem_ptr(bcx, nodes_ptr, cc64, i64::from(NODE_SIZE));
        let nf = load_unaligned(bcx, types::I32, nptr, OFF_NAME_AND_FLAGS);
        let nid = bcx.ins().band_imm_s(nf, 0x00FF_FFFF);
        let name_ok = bcx
            .ins()
            .icmp_imm_s(IntCC::Equal, nid, i64::from(qname_idx));
        let b_adv = bcx.create_block();
        bcx.ins().brif(name_ok, b_adv, &[], bail_block, &[]);
        bcx.seal_block(b_adv);
        bcx.switch_to_block(b_adv);
        let nxt_linked = load_unaligned(bcx, types::I32, nptr, OFF_NEXT_SIBLING);
        let nxt_contig = bcx.ins().iadd_imm_s(cc, 1);
        let nxt = bcx.ins().select(is_contig, nxt_contig, nxt_linked);
        bcx.def_var(cur_child_var, nxt);
        nptr
    };

    // Map `UnparseOp::EnterComplex` PCs to jump-table lookups.
    let mut choice_first_qname_cache: BTreeMap<u16, Vec<(u16, u32)>> = BTreeMap::new();
    for (idx, tbl) in plan.unparse_choice_tables.iter().enumerate() {
        let mut entries = Vec::new();
        for ent in tbl.entries.iter() {
            if let Some(q) = ent.first_qname_idx {
                entries.push((q, ent.target_pc));
            }
        }
        choice_first_qname_cache.insert(idx as u16, entries);
    }

    bcx.ins().jump(start_blk, &[]);

    for (pc, op) in ops.iter().enumerate() {
        let Some(&blk) = blocks.get(pc) else {
            continue;
        };
        let next_blk = blocks
            .get(pc.saturating_add(1))
            .copied()
            .unwrap_or(ok_ret_block);
        bcx.switch_to_block(blk);

        match *op {
            UnparseOp::EnterComplex {
                term_id,
                qname_idx,
                align_bits,
                leading_skip_bits,
                fill_byte,
                initiator,
                bit_order,
                expected_bits,
            } => {
                if bit_order != BitOrder::MostSignificantBitFirst
                    || leading_skip_bits % 8 != 0
                    || expected_bits.is_some_and(|b| b % 8 != 0)
                {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                }
                let lit = if initiator.is_some() {
                    let Some(bytes) = static_ascii_initiator_bytes(schema, term_id) else {
                        bcx.ins().jump(bail_block, &[]);
                        continue;
                    };
                    bytes
                } else {
                    &[]
                };
                let fd = bcx.use_var(frame_depth_var);
                let fd_ok = bcx.ins().icmp_imm_s(
                    IntCC::UnsignedLessThan,
                    fd,
                    MAX_BYTECODE_VM_FRAMES as i64,
                );
                let c0 = bcx.create_block();
                bcx.ins().brif(fd_ok, c0, &[], bail_block, &[]);
                bcx.seal_block(c0);
                bcx.switch_to_block(c0);

                let c_idx = bcx.use_var(cur_child_var);
                let nptr = load_next_child_match(bcx, qname_idx);
                let saved_next = bcx.use_var(cur_child_var);
                let saved_end = bcx.use_var(child_end_var);

                if leading_skip_bits > 0 {
                    let op0 = bcx.use_var(out_pos_var);
                    let tgt = bcx.ins().iadd_imm_s(op0, i64::from(leading_skip_bits / 8));
                    let ok = bcx.ins().icmp(IntCC::UnsignedLessThanOrEqual, tgt, out_cap);
                    let c = bcx.create_block();
                    bcx.ins().brif(ok, c, &[], bail_block, &[]);
                    bcx.seal_block(c);
                    bcx.switch_to_block(c);
                    let fb = bcx.ins().iconst(types::I8, i64::from(fill_byte));
                    emit_fill_to(bcx, out_ptr, op0, tgt, fb);
                    bcx.def_var(out_pos_var, tgt);
                }
                if align_bits > 8 {
                    let op0 = bcx.use_var(out_pos_var);
                    emit_align_forward(bcx, out_pos_var, align_bits);
                    let op1 = bcx.use_var(out_pos_var);
                    let ok = bcx.ins().icmp(IntCC::UnsignedLessThanOrEqual, op1, out_cap);
                    let c = bcx.create_block();
                    bcx.ins().brif(ok, c, &[], bail_block, &[]);
                    bcx.seal_block(c);
                    bcx.switch_to_block(c);
                    let fb = bcx.ins().iconst(types::I8, i64::from(fill_byte));
                    emit_fill_to(bcx, out_ptr, op0, op1, fb);
                }
                emit_write_literal(bcx, out_ptr, out_cap, out_pos_var, lit, bail_block);

                let frame_end = if let Some(ebits) = expected_bits {
                    let op0 = bcx.use_var(out_pos_var);
                    let fe = bcx.ins().iadd_imm_s(op0, i64::from(ebits / 8));
                    let ok = bcx.ins().icmp(IntCC::UnsignedLessThanOrEqual, fe, out_cap);
                    let c = bcx.create_block();
                    bcx.ins().brif(ok, c, &[], bail_block, &[]);
                    bcx.seal_block(c);
                    bcx.switch_to_block(c);
                    fe
                } else {
                    bcx.ins().iconst(types::I64, -1)
                };

                let _ep = slot_elem_ptr(bcx, slot_saved_next, fd, 4);
                store_unaligned(bcx, saved_next, _ep, 0);
                let _ep = slot_elem_ptr(bcx, slot_saved_end, fd, 4);
                store_unaligned(bcx, saved_end, _ep, 0);
                let _ep = slot_elem_ptr(bcx, slot_parent, fd, 4);
                store_unaligned(bcx, c_idx, _ep, 0);
                let _ep = slot_elem_ptr(bcx, slot_frame_end, fd, 8);
                store_unaligned(bcx, frame_end, _ep, 0);
                let _dv = bcx.ins().iadd_imm_s(fd, 1);
                bcx.def_var(frame_depth_var, _dv);

                let fc = load_unaligned(bcx, types::I32, nptr, OFF_FIRST_CHILD);
                let cc = load_unaligned(bcx, types::I32, nptr, OFF_CHILD_COUNT);
                let nf = load_unaligned(bcx, types::I32, nptr, OFF_NAME_AND_FLAGS);
                let cb = bcx
                    .ins()
                    .band_imm_s(nf, i64::from(ARENA_CONTIGUOUS_FLAG_MASK));
                let is_contig = bcx.ins().icmp_imm_s(IntCC::NotEqual, cb, 0);
                let none32 = bcx.ins().iconst(types::I32, -1i64);
                let fc_cc = bcx.ins().iadd(fc, cc);
                let ce_val = bcx.ins().select(is_contig, fc_cc, none32);
                bcx.def_var(cur_child_var, fc);
                bcx.def_var(child_end_var, ce_val);
                bcx.ins().jump(next_blk, &[]);
            }
            UnparseOp::ExitComplex {
                trailing_skip_bits,
                fill_byte,
                ..
            } => {
                if trailing_skip_bits % 8 != 0 {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                }
                let fd = bcx.use_var(frame_depth_var);
                let fd_gt0 = bcx.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, fd, 0);
                let c = bcx.create_block();
                bcx.ins().brif(fd_gt0, c, &[], bail_block, &[]);
                bcx.seal_block(c);
                bcx.switch_to_block(c);
                let fm1 = bcx.ins().iadd_imm_s(fd, -1);
                bcx.def_var(frame_depth_var, fm1);

                // Ensure all direct children of the closed complex element were consumed.
                let cc = bcx.use_var(cur_child_var);
                let ce = bcx.use_var(child_end_var);
                let is_contig = bcx.ins().icmp_imm_s(IntCC::NotEqual, ce, -1i64);
                let e1 = bcx.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, cc, ce);
                let e2 = bcx.ins().icmp_imm_s(IntCC::Equal, cc, -1i64);
                let exhausted = bcx.ins().select(is_contig, e1, e2);
                let c2 = bcx.create_block();
                bcx.ins().brif(exhausted, c2, &[], bail_block, &[]);
                bcx.seal_block(c2);
                bcx.switch_to_block(c2);

                let _ep = slot_elem_ptr(bcx, slot_frame_end, fm1, 8);
                let fe = load_unaligned(bcx, types::I64, _ep, 0);
                let has_fe = bcx.ins().icmp_imm_s(IntCC::NotEqual, fe, -1);
                let fe_blk = bcx.create_block();
                let after_fe = bcx.create_block();
                bcx.ins().brif(has_fe, fe_blk, &[], after_fe, &[]);
                bcx.seal_block(fe_blk);
                bcx.switch_to_block(fe_blk);
                let op0 = bcx.use_var(out_pos_var);
                let ok_fe = bcx.ins().icmp(IntCC::UnsignedLessThanOrEqual, op0, fe);
                let fe_fill = bcx.create_block();
                bcx.ins().brif(ok_fe, fe_fill, &[], bail_block, &[]);
                bcx.seal_block(fe_fill);
                bcx.switch_to_block(fe_fill);
                let fb = bcx.ins().iconst(types::I8, i64::from(fill_byte));
                emit_fill_to(bcx, out_ptr, op0, fe, fb);
                bcx.def_var(out_pos_var, fe);
                bcx.ins().jump(after_fe, &[]);
                bcx.seal_block(after_fe);
                bcx.switch_to_block(after_fe);

                if trailing_skip_bits > 0 {
                    let op1 = bcx.use_var(out_pos_var);
                    let tgt = bcx.ins().iadd_imm_s(op1, i64::from(trailing_skip_bits / 8));
                    let ok = bcx.ins().icmp(IntCC::UnsignedLessThanOrEqual, tgt, out_cap);
                    let c3 = bcx.create_block();
                    bcx.ins().brif(ok, c3, &[], bail_block, &[]);
                    bcx.seal_block(c3);
                    bcx.switch_to_block(c3);
                    let fb = bcx.ins().iconst(types::I8, i64::from(fill_byte));
                    emit_fill_to(bcx, out_ptr, op1, tgt, fb);
                    bcx.def_var(out_pos_var, tgt);
                }

                let _ep = slot_elem_ptr(bcx, slot_saved_next, fm1, 4);
                let saved_next = load_unaligned(bcx, types::I32, _ep, 0);
                let _ep = slot_elem_ptr(bcx, slot_saved_end, fm1, 4);
                let saved_end = load_unaligned(bcx, types::I32, _ep, 0);
                bcx.def_var(cur_child_var, saved_next);
                bcx.def_var(child_end_var, saved_end);
                bcx.ins().jump(next_blk, &[]);
            }
            UnparseOp::ApplyFraming {
                align_bits,
                skip_bits,
                fill_byte,
                bit_order,
            } => {
                if bit_order != BitOrder::MostSignificantBitFirst || skip_bits % 8 != 0 {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                }
                let op0 = bcx.use_var(out_pos_var);
                emit_align_forward(bcx, out_pos_var, align_bits);
                let op1 = bcx.use_var(out_pos_var);
                let tgt = bcx.ins().iadd_imm_s(op1, i64::from(skip_bits / 8));
                let ok = bcx.ins().icmp(IntCC::UnsignedLessThanOrEqual, tgt, out_cap);
                let c = bcx.create_block();
                bcx.ins().brif(ok, c, &[], bail_block, &[]);
                bcx.seal_block(c);
                bcx.switch_to_block(c);
                let fb = bcx.ins().iconst(types::I8, i64::from(fill_byte));
                emit_fill_to(bcx, out_ptr, op0, tgt, fb);
                bcx.def_var(out_pos_var, tgt);
                bcx.ins().jump(next_blk, &[]);
            }
            UnparseOp::WriteInitiator { term_id, .. } => {
                let Some(lit) = static_ascii_initiator_bytes(schema, term_id) else {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                };
                emit_write_literal(bcx, out_ptr, out_cap, out_pos_var, lit, bail_block);
                bcx.ins().jump(next_blk, &[]);
            }
            UnparseOp::RunFixedBinarySeq { name_table_idx, .. } => {
                let Some(fops) = plan.fixed_seq_fused_ops.get(usize::from(name_table_idx)) else {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                };
                if fops.is_empty()
                    || !emit_unparse_fixed_seq(
                        bcx,
                        fops,
                        nodes_ptr,
                        bytes_ptr,
                        bytes_len,
                        out_ptr,
                        out_cap,
                        out_pos_var,
                        cur_child_var,
                        child_end_var,
                        bail_block,
                    )
                {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                }
                bcx.ins().jump(next_blk, &[]);
            }
            UnparseOp::UnparseSimpleElement { term_id, qname_idx } => {
                let Some((op, byte_len)) = classify_aligned_simple_term(schema, term_id) else {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                };
                let opos = bcx.use_var(out_pos_var);
                let oend = bcx.ins().iadd_imm_s(opos, i64::from(byte_len));
                let ok = bcx
                    .ins()
                    .icmp(IntCC::UnsignedLessThanOrEqual, oend, out_cap);
                let c = bcx.create_block();
                bcx.ins().brif(ok, c, &[], bail_block, &[]);
                bcx.seal_block(c);
                bcx.switch_to_block(c);
                let wptr = bcx.ins().iadd(out_ptr, opos);

                // Support `dfdl:outputValueCalc="{ fn:count(../item) }"` directly in JIT!
                if let Some(target_qname) =
                    resolve_ovc_count_sibling_qname_idx(schema, plan, term_id)
                {
                    let fd = bcx.use_var(frame_depth_var);
                    let fd_gt0 = bcx.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, fd, 0);
                    let c2 = bcx.create_block();
                    bcx.ins().brif(fd_gt0, c2, &[], bail_block, &[]);
                    bcx.seal_block(c2);
                    bcx.switch_to_block(c2);
                    let fm1 = bcx.ins().iadd_imm_s(fd, -1);
                    let _ep = slot_elem_ptr(bcx, slot_parent, fm1, 4);
                    let parent_idx = load_unaligned(bcx, types::I32, _ep, 0);
                    let cnt = emit_count_children(bcx, nodes_ptr, parent_idx, target_qname);
                    match op {
                        AlignedScalarOp::U8 => {
                            let _sv = bcx.ins().ireduce(types::I8, cnt);
                            store_unaligned(bcx, _sv, wptr, 0);
                        }
                        AlignedScalarOp::U16Be | AlignedScalarOp::U16Le => {
                            let c16 = bcx.ins().ireduce(types::I16, cnt);
                            let v = maybe_bswap(bcx, c16, matches!(op, AlignedScalarOp::U16Be));
                            store_unaligned(bcx, v, wptr, 0);
                        }
                        AlignedScalarOp::U32Be | AlignedScalarOp::U32Le => {
                            let v = maybe_bswap(bcx, cnt, matches!(op, AlignedScalarOp::U32Be));
                            store_unaligned(bcx, v, wptr, 0);
                        }
                        _ => {
                            bcx.ins().jump(bail_block, &[]);
                            continue;
                        }
                    }
                    bcx.def_var(out_pos_var, oend);
                    // Optionally consume matching child node if present in infoset.
                    let cc = bcx.use_var(cur_child_var);
                    let ce = bcx.use_var(child_end_var);
                    let is_contig = bcx.ins().icmp_imm_s(IntCC::NotEqual, ce, -1i64);
                    let h1 = bcx.ins().icmp(IntCC::UnsignedLessThan, cc, ce);
                    let h2 = bcx.ins().icmp_imm_s(IntCC::NotEqual, cc, -1i64);
                    let has_cur = bcx.ins().select(is_contig, h1, h2);
                    let skip_blk = bcx.create_block();
                    let done_ovc = bcx.create_block();
                    bcx.ins().brif(has_cur, skip_blk, &[], done_ovc, &[]);
                    bcx.seal_block(skip_blk);
                    bcx.switch_to_block(skip_blk);
                    let cptr = elem_ptr(bcx, nodes_ptr, cc, i64::from(NODE_SIZE));
                    let nf = load_unaligned(bcx, types::I32, cptr, OFF_NAME_AND_FLAGS);
                    let nid = bcx.ins().band_imm_s(nf, 0x00FF_FFFF);
                    let eq = bcx
                        .ins()
                        .icmp_imm_s(IntCC::Equal, nid, i64::from(qname_idx));
                    let adv_blk = bcx.create_block();
                    bcx.ins().brif(eq, adv_blk, &[], done_ovc, &[]);
                    bcx.seal_block(adv_blk);
                    bcx.switch_to_block(adv_blk);
                    let nxt_linked = load_unaligned(bcx, types::I32, cptr, OFF_NEXT_SIBLING);
                    let cc_p1 = bcx.ins().iadd_imm_s(cc, 1);
                    let nxt = bcx.ins().select(is_contig, cc_p1, nxt_linked);
                    bcx.def_var(cur_child_var, nxt);
                    bcx.ins().jump(done_ovc, &[]);
                    bcx.seal_block(done_ovc);
                    bcx.switch_to_block(done_ovc);
                    bcx.ins().jump(next_blk, &[]);
                } else {
                    let nptr = load_next_child_match(bcx, qname_idx);
                    if !emit_encode_aligned_scalar(
                        bcx, op, byte_len, nptr, bytes_ptr, bytes_len, wptr, None, bail_block,
                    ) {
                        bcx.ins().jump(bail_block, &[]);
                        continue;
                    }
                    bcx.def_var(out_pos_var, oend);
                    bcx.ins().jump(next_blk, &[]);
                }
            }
            UnparseOp::ChoiceSelect { table_idx, .. } => {
                let Some(entries) = choice_first_qname_cache.get(&table_idx) else {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                };
                if entries.is_empty() {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                }
                let cc = bcx.use_var(cur_child_var);
                let ce = bcx.use_var(child_end_var);
                let is_contig = bcx.ins().icmp_imm_s(IntCC::NotEqual, ce, -1i64);
                let h1 = bcx.ins().icmp(IntCC::UnsignedLessThan, cc, ce);
                let h2 = bcx.ins().icmp_imm_s(IntCC::NotEqual, cc, -1i64);
                let has_cur = bcx.ins().select(is_contig, h1, h2);
                let c = bcx.create_block();
                bcx.ins().brif(has_cur, c, &[], bail_block, &[]);
                bcx.seal_block(c);
                bcx.switch_to_block(c);
                let cc64 = bcx.ins().uextend(types::I64, cc);
                let in_b = bcx.ins().icmp(IntCC::UnsignedLessThan, cc64, nodes_len);
                let c2 = bcx.create_block();
                bcx.ins().brif(in_b, c2, &[], bail_block, &[]);
                bcx.seal_block(c2);
                bcx.switch_to_block(c2);
                let nptr = elem_ptr(bcx, nodes_ptr, cc64, i64::from(NODE_SIZE));
                let nf = load_unaligned(bcx, types::I32, nptr, OFF_NAME_AND_FLAGS);
                let nid = bcx.ins().band_imm_s(nf, 0x00FF_FFFF);
                for &(q, target_pc) in entries {
                    if let Some(&tb) = blocks.get(target_pc as usize) {
                        let eq = bcx.ins().icmp_imm_s(IntCC::Equal, nid, i64::from(q));
                        let nxt = bcx.create_block();
                        bcx.ins().brif(eq, tb, &[], nxt, &[]);
                        bcx.seal_block(nxt);
                        bcx.switch_to_block(nxt);
                    }
                }
                bcx.ins().jump(bail_block, &[]);
            }
            UnparseOp::LoopFixedBegin { count, end_pc, .. } => {
                let Some(&end_blk) = blocks.get(end_pc as usize) else {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                };
                if count == 0 {
                    bcx.ins().jump(end_blk, &[]);
                    continue;
                }
                let ld = bcx.use_var(loop_depth_var);
                let ok =
                    bcx.ins()
                        .icmp_imm_s(IntCC::UnsignedLessThan, ld, MAX_BYTECODE_VM_LOOPS as i64);
                let c = bcx.create_block();
                bcx.ins().brif(ok, c, &[], bail_block, &[]);
                bcx.seal_block(c);
                bcx.switch_to_block(c);
                let rem = bcx
                    .ins()
                    .iconst(types::I32, i64::from(count.saturating_sub(1)));
                let z0 = bcx.ins().iconst(types::I32, 0);
                let _ep = slot_elem_ptr(bcx, slot_loop_rem, ld, 4);
                store_unaligned(bcx, rem, _ep, 0);
                let _ep = slot_elem_ptr(bcx, slot_loop_mode, ld, 4);
                store_unaligned(bcx, z0, _ep, 0);
                let _dv = bcx.ins().iadd_imm_s(ld, 1);
                bcx.def_var(loop_depth_var, _dv);
                bcx.ins().jump(next_blk, &[]);
            }
            UnparseOp::LoopArenaCountBegin {
                qname_idx,
                min_occurs,
                end_pc,
                ..
            } => {
                let Some(&end_blk) = blocks.get(end_pc as usize) else {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                };
                let cc = bcx.use_var(cur_child_var);
                let ce = bcx.use_var(child_end_var);
                let is_contig = bcx.ins().icmp_imm_s(IntCC::NotEqual, ce, -1i64);
                let h1 = bcx.ins().icmp(IntCC::UnsignedLessThan, cc, ce);
                let h2 = bcx.ins().icmp_imm_s(IntCC::NotEqual, cc, -1i64);
                let has_cur = bcx.ins().select(is_contig, h1, h2);
                let check_match = bcx.create_block();
                let no_match = bcx.create_block();
                let enter_blk = bcx.create_block();
                bcx.ins().brif(has_cur, check_match, &[], no_match, &[]);
                bcx.seal_block(check_match);
                bcx.switch_to_block(check_match);
                let cptr = elem_ptr(bcx, nodes_ptr, cc, i64::from(NODE_SIZE));
                let nf = load_unaligned(bcx, types::I32, cptr, OFF_NAME_AND_FLAGS);
                let nid = bcx.ins().band_imm_s(nf, 0x00FF_FFFF);
                let eq = bcx
                    .ins()
                    .icmp_imm_s(IntCC::Equal, nid, i64::from(qname_idx));
                bcx.ins().brif(eq, enter_blk, &[], no_match, &[]);
                bcx.seal_block(no_match);
                bcx.switch_to_block(no_match);
                if min_occurs > 0 {
                    bcx.ins().jump(bail_block, &[]);
                } else {
                    bcx.ins().jump(end_blk, &[]);
                }
                bcx.seal_block(enter_blk);
                bcx.switch_to_block(enter_blk);
                let ld = bcx.use_var(loop_depth_var);
                let ok =
                    bcx.ins()
                        .icmp_imm_s(IntCC::UnsignedLessThan, ld, MAX_BYTECODE_VM_LOOPS as i64);
                let c = bcx.create_block();
                bcx.ins().brif(ok, c, &[], bail_block, &[]);
                bcx.seal_block(c);
                bcx.switch_to_block(c);
                let one32 = bcx.ins().iconst(types::I32, 1);
                let qv = bcx.ins().iconst(types::I32, i64::from(qname_idx));
                let _ep = slot_elem_ptr(bcx, slot_loop_mode, ld, 4);
                store_unaligned(bcx, one32, _ep, 0);
                let _ep = slot_elem_ptr(bcx, slot_loop_qname, ld, 4);
                store_unaligned(bcx, qv, _ep, 0);
                let _dv = bcx.ins().iadd_imm_s(ld, 1);
                bcx.def_var(loop_depth_var, _dv);
                bcx.ins().jump(next_blk, &[]);
            }
            UnparseOp::LoopEnd { begin_pc } => {
                let Some(&body_blk) = blocks.get(begin_pc.saturating_add(1) as usize) else {
                    bcx.ins().jump(bail_block, &[]);
                    continue;
                };
                let ld = bcx.use_var(loop_depth_var);
                let gt0 = bcx.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, ld, 0);
                let c = bcx.create_block();
                bcx.ins().brif(gt0, c, &[], bail_block, &[]);
                bcx.seal_block(c);
                bcx.switch_to_block(c);
                let lm1 = bcx.ins().iadd_imm_s(ld, -1);
                let _ep = slot_elem_ptr(bcx, slot_loop_mode, lm1, 4);
                let mode = load_unaligned(bcx, types::I32, _ep, 0);
                let is_arena = bcx.ins().icmp_imm_s(IntCC::NotEqual, mode, 0);
                let arena_blk = bcx.create_block();
                let fixed_blk = bcx.create_block();
                let pop_blk = bcx.create_block();
                bcx.ins().brif(is_arena, arena_blk, &[], fixed_blk, &[]);
                bcx.seal_block(arena_blk);
                bcx.seal_block(fixed_blk);

                bcx.switch_to_block(arena_blk);
                let cc = bcx.use_var(cur_child_var);
                let ce = bcx.use_var(child_end_var);
                let is_contig = bcx.ins().icmp_imm_s(IntCC::NotEqual, ce, -1i64);
                let h1 = bcx.ins().icmp(IntCC::UnsignedLessThan, cc, ce);
                let h2 = bcx.ins().icmp_imm_s(IntCC::NotEqual, cc, -1i64);
                let has_cur = bcx.ins().select(is_contig, h1, h2);
                let chk_q = bcx.create_block();
                bcx.ins().brif(has_cur, chk_q, &[], pop_blk, &[]);
                bcx.seal_block(chk_q);
                bcx.switch_to_block(chk_q);
                let _ep = slot_elem_ptr(bcx, slot_loop_qname, lm1, 4);
                let qv = load_unaligned(bcx, types::I32, _ep, 0);
                let cptr = elem_ptr(bcx, nodes_ptr, cc, i64::from(NODE_SIZE));
                let nf = load_unaligned(bcx, types::I32, cptr, OFF_NAME_AND_FLAGS);
                let nid = bcx.ins().band_imm_s(nf, 0x00FF_FFFF);
                let eq = bcx.ins().icmp(IntCC::Equal, nid, qv);
                bcx.ins().brif(eq, body_blk, &[], pop_blk, &[]);

                bcx.switch_to_block(fixed_blk);
                let rem_p = slot_elem_ptr(bcx, slot_loop_rem, lm1, 4);
                let rem_v = load_unaligned(bcx, types::I32, rem_p, 0);
                let more = bcx.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, rem_v, 0);
                let dec_blk = bcx.create_block();
                bcx.ins().brif(more, dec_blk, &[], pop_blk, &[]);
                bcx.seal_block(dec_blk);
                bcx.switch_to_block(dec_blk);
                let _sv = bcx.ins().iadd_imm_s(rem_v, -1);
                store_unaligned(bcx, _sv, rem_p, 0);
                bcx.ins().jump(body_blk, &[]);

                bcx.seal_block(pop_blk);
                bcx.switch_to_block(pop_blk);
                bcx.def_var(loop_depth_var, lm1);
                bcx.ins().jump(next_blk, &[]);
            }
            UnparseOp::Jump(target) => {
                let tb = blocks.get(target as usize).copied().unwrap_or(bail_block);
                bcx.ins().jump(tb, &[]);
            }
            UnparseOp::Halt => {
                bcx.ins().jump(ok_ret_block, &[]);
            }
            _ => {
                bcx.ins().jump(bail_block, &[]);
            }
        }
    }

    for blk in blocks {
        bcx.seal_block(blk);
    }
    Ok(())
}

impl JitLinearCodec {
    /// Compiles a schema's [`LinearBytecodePlan`] into native Cranelift parse & unparse codecs.
    ///
    /// # Errors
    /// Returns [`JitError::UnsupportedSchema`] if `schema` lacks an eligible, PoU-free
    /// `LinearBytecodePlan`, or [`JitError::CompilationFailed`] if Cranelift IR emission fails.
    pub fn compile(schema: &SemanticSchema) -> JitResult<Self> {
        let Some(plan) = schema.linear_bytecode() else {
            return Err(JitError::UnsupportedSchema(
                "schema has no LinearBytecodePlan".to_string(),
            ));
        };
        if !plan.parse_eligible || !plan.unparse_eligible || plan.has_pous {
            return Err(JitError::UnsupportedSchema(
                "LinearBytecodePlan must be parse/unparse eligible and PoU-free".to_string(),
            ));
        }
        let mut module = create_jit_module()?;
        ensure_ptr_width_parity(module.target_config().pointer_type())?;

        let (parse_id, parse_code) = compile_parse_fn(&mut module, schema, plan)?;
        let (unparse_id, unparse_code) = compile_unparse_fn(&mut module, schema, plan)?;
        module
            .finalize_definitions()
            .map_err(|e| JitError::CompilationFailed(e.to_string()))?;

        let parse_ptr = module.get_finalized_function(parse_id);
        let unparse_ptr = module.get_finalized_function(unparse_id);
        // SAFETY: Both signatures were verified against host 64-bit pointer width and C ABI.
        let parse_fn: JitLinearParseFn = unsafe { core::mem::transmute(parse_ptr) };
        let unparse_fn: JitLinearUnparseFn = unsafe { core::mem::transmute(unparse_ptr) };

        let sizes = estimate_plan_sizes(schema, plan);
        let qnames = Arc::clone(&plan.qnames);
        Ok(Self {
            _memory: OwnedJitMemory::new(module),
            parse_fn,
            unparse_fn,
            qnames,
            sizes,
            parse_code,
            unparse_code,
        })
    }

    /// Computes conservative `(max_nodes, max_bytes)` for `prepare_jit_write`.
    #[inline]
    fn estimate_parse_caps(&self, input_len: usize) -> (usize, usize) {
        if self.sizes.min_iter_wire_bytes == 0 {
            return (self.sizes.base_nodes, self.sizes.base_bytes);
        }
        let max_iters = input_len
            .checked_div(self.sizes.min_iter_wire_bytes)
            .unwrap_or(0);
        let nodes = self
            .sizes
            .base_nodes
            .saturating_add(max_iters.saturating_mul(self.sizes.per_iter_max_nodes));
        let bytes = self
            .sizes
            .base_bytes
            .saturating_add(max_iters.saturating_mul(self.sizes.per_iter_max_bytes));
        (nodes, bytes)
    }

    /// Executes native JIT parsing strictly with no fallback, returning `None` on bailout/error.
    pub fn try_parse_jit_only(
        &self,
        input: &[u8],
        arena: &mut InfosetArena,
    ) -> Option<JitParseOut> {
        let (max_nodes, max_bytes) = self.estimate_parse_caps(input.len());
        let (nodes, bytes) = arena
            .prepare_jit_write_for_qnames(&self.qnames, max_nodes, max_bytes)
            .ok()?;
        let mut out = JitParseOut::default();
        // SAFETY: `nodes` and `bytes` are disjoint mutable slices of lengths `nodes.len()` /
        // `bytes.len()`, `input` is a valid immutable slice, and `out` is valid stack storage.
        let ret = unsafe {
            (self.parse_fn)(
                input.as_ptr(),
                input.len(),
                nodes.as_mut_ptr(),
                nodes.len(),
                bytes.as_mut_ptr(),
                bytes.len(),
                &mut out,
            )
        };
        if ret == 0 && out.consumed_bytes == input.len() {
            arena.commit_jit_write(
                out.written_nodes,
                out.written_bytes,
                Some(ArenaNodeId(out.root_idx)),
            );
            Some(out)
        } else {
            arena.reset();
            None
        }
    }

    /// Parses `input` into `arena` via Cranelift JIT, transparently falling back to
    /// `dfdl_parser::parse_into_arena` on bailouts, leftover bytes, location tracking, or errors.
    pub fn parse_into_arena(
        &self,
        schema: &SemanticSchema,
        input: &[u8],
        arena: &mut InfosetArena,
    ) -> DFDLResult<()> {
        if self.try_parse_jit_only(input, arena).is_some() {
            return Ok(());
        }
        dfdl_parser::parse_into_arena(
            schema,
            &mut dfdl_core::io::bitstream::BitReader::new(
                dfdl_core::io::source::SliceByteSource::new(input),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            ),
            arena,
        )
    }

    /// Executes native JIT unparsing strictly with no fallback, returning `None` on bailout/error.
    pub fn try_unparse_jit_only(&self, arena: &InfosetArena, out: &mut Vec<u8>) -> Option<usize> {
        if !arena.is_bound_to_qnames(&self.qnames) {
            return None;
        }
        let root_id = arena.root()?;
        let root = arena.node(root_id)?;
        let cap = self.sizes.base_unparse_wire.saturating_add(
            (root.child_count as usize).saturating_mul(self.sizes.per_child_max_wire),
        );
        out.clear();
        if out.capacity() < cap {
            out.try_reserve(cap.saturating_sub(out.capacity())).ok()?;
        }
        let out_cap = out.capacity();
        let nodes = arena.nodes_slice();
        let bytes = arena.bytes_slab();
        // SAFETY: `nodes` and `bytes` are valid immutable slices, `out` has `out_cap` writable
        // bytes (`spare_capacity_mut`), and `unparse_fn` bounds-checks every read/write and
        // initializes every byte in `0..ret` before returning a non-negative length.
        let ret = unsafe {
            (self.unparse_fn)(
                nodes.as_ptr(),
                nodes.len(),
                bytes.as_ptr(),
                bytes.len(),
                root_id.0,
                out.as_mut_ptr(),
                out_cap,
            )
        };
        if ret >= 0 && (ret as usize) <= out_cap {
            let written = ret as usize;
            // SAFETY: `unparse_fn` initialized every byte in `0..written` with `written <= out_cap`.
            unsafe {
                out.set_len(written);
            }
            Some(written)
        } else {
            out.clear();
            None
        }
    }

    /// Unparses `arena` into `out` via Cranelift JIT, transparently falling back to
    /// `dfdl_unparser::unparse_arena` on bailouts or errors.
    pub fn unparse_arena(
        &self,
        schema: &SemanticSchema,
        arena: &InfosetArena,
        out: &mut Vec<u8>,
    ) -> DFDLResult<()> {
        if self.try_unparse_jit_only(arena, out).is_some() {
            return Ok(());
        }
        out.clear();
        let mut sink = VecByteSink::with_capacity(self.sizes.base_unparse_wire);
        let mut writer = BitWriter::new(
            &mut sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        dfdl_unparser::unparse_arena(schema, &mut writer, arena)?;
        out.extend_from_slice(sink.as_slice());
        Ok(())
    }

    /// Returns the raw emitted native machine code bytes for the parse function.
    #[must_use]
    pub fn parse_machine_code(&self) -> &[u8] {
        &self.parse_code
    }

    /// Returns the raw emitted native machine code bytes for the unparse function.
    #[must_use]
    pub fn unparse_machine_code(&self) -> &[u8] {
        &self.unparse_code
    }
}
