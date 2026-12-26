//! Iterative stack-based bytecode VM executing `LinearBytecodePlan::unparse_ops` directly
//! from `InfosetArena`.
//!
//! Executes fixed binary sequences, lookAhead/speculative `xs:choice`, delimited text sequences
//! (e.g., CSV), `inputValueCalc` skipping, and dynamic explicit-byte-length strings with compact
//! fixed stack arrays (`[Frame; 8]` / `[Loop; 4]`) and zero steady-state heap allocations.
//!
//! For hybrid schemas containing `CallGeneral`, materializes that single child subtree into an
//! `InfosetElement` and invokes a callback wrapping a scoped `UnparserEngine` directly over the
//! live `BitWriter` so stream-relative alignment stays exact.

extern crate alloc;
use alloc::format;

use dfdl_core::encoding::EncodingKind;
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::{
    ArenaElementState, ArenaNodeId, ArenaValue, DfdlSimpleType, DfdlValue, InfosetArena,
    InfosetElement,
};
use dfdl_core::io::traits::ByteSink;
use dfdl_expression::eval_expr_program_on_arena;
use dfdl_sir::semantic::arena_eligibility::extract_ovc_count_sibling_local;
use dfdl_sir::semantic::bytecode::{
    BytecodeDelimScalarKind, BytecodeNewLine, LinearBytecodePlan, UnparseOp,
    MAX_BYTECODE_VM_FRAMES, MAX_BYTECODE_VM_LOOPS,
};
use dfdl_sir::semantic::{
    BoundExprOp, DelimiterKind, ExprId, ExprOrigin, SemanticSchema, SemanticTermKind,
};
use dfdl_sir::types::NodeId;

use super::arena::{
    count_parent_siblings, extract_arena_scalar, usize_to_arena_int, ArenaChildCursor,
    DirectArenaUnparser,
};
use super::framing::write_fill_padding;

/// Callback invoked for hybrid `UnparseOp::CallGeneral` subtrees against the live writer.
pub(super) type UnparseCallGeneralFn<'c, BS> =
    dyn FnMut(&mut DirectArenaUnparser<'_, '_, BS>, NodeId, &InfosetElement) -> DFDLResult<()> + 'c;

/// Sentinel encoding an implicit-length complex frame without `Option` tag overhead.
const IMPLICIT_BITS: u32 = u32::MAX;

/// Active complex-element frame pushed by `UnparseOp::EnterComplex`.
#[derive(Clone, Copy)]
struct UnparseComplexFrame {
    /// Cursor of the enclosing parent node restored on `ExitComplex`.
    prev_cursor: ArenaChildCursor,
    /// Arena node ID of the enclosing parent restored on `ExitComplex`.
    prev_parent: ArenaNodeId,
    /// Content start bit offset (after alignment and initiator) for `FixedBits` framing.
    start_bit: usize,
    /// Optional explicit content width in bits (`IMPLICIT_BITS` means implicit).
    expected_bits: u32,
    /// Effective bit order restored before emitting trailing fill bits.
    bit_order: dfdl_core::io::traits::BitOrder,
}

/// Stack frame capacity for shallow schemas (W1/W2a/W2b/W3/W4/W5).
const SHALLOW_VM_FRAMES: usize = 4;

/// Loop frame capacity for shallow schemas (W1/W2a/W2b/W3/W4/W5).
const SHALLOW_VM_LOOPS: usize = 2;

/// Blank frame initializer keeping the VM stack compact without `Option` discriminants.
const EMPTY_FRAME: UnparseComplexFrame = UnparseComplexFrame {
    prev_cursor: ArenaChildCursor {
        next_id: dfdl_core::infoset::ARENA_NONE,
        contiguous_end: 0,
    },
    prev_parent: ArenaNodeId(0),
    start_bit: 0,
    expected_bits: IMPLICIT_BITS,
    bit_order: dfdl_core::io::traits::BitOrder::MostSignificantBitFirst,
};

/// Active loop frame pushed by `LoopFixedBegin` or `LoopArenaCountBegin`.
#[derive(Clone, Copy)]
struct UnparseLoopFrame {
    /// Number of iterations completed so far.
    done: u32,
    /// Target iterations remaining (`LoopFixedBegin` count or counted matching arena children).
    target: u32,
}

/// Blank loop initializer keeping the VM loop stack compact without `Option` discriminants.
const EMPTY_LOOP: UnparseLoopFrame = UnparseLoopFrame { done: 0, target: 0 };

/// Evaluates a compiled `ExprId` directly against `arena` without allocating `InfosetDocument`.
fn eval_len_expr_on_arena(
    schema: &SemanticSchema,
    expr_id: ExprId,
    arena: &InfosetArena,
    parent_id: ArenaNodeId,
) -> DFDLResult<usize> {
    let bad = || {
        DFDLError::new_static(
            DFDLErrorKind::Unparse,
            "Unparse Error: Dynamic length expression must yield a non-negative integer",
        )
    };
    let Some(entry) = schema.expr_entry(expr_id) else {
        return Err(DFDLError::new_static(
            DFDLErrorKind::InternalInvariant,
            "Bytecode unparse VM missing ExprId entry",
        ));
    };
    let policy = schema.unqualified_path_step_policy();
    let val = match &entry.bound_op {
        Some(BoundExprOp::Literal(v)) => v.clone(),
        Some(BoundExprOp::Bytecode(prog)) => {
            match eval_expr_program_on_arena(prog, arena, Some(parent_id), None, policy)? {
                Some(v) => v,
                None => return Err(bad()),
            }
        }
        _ => {
            return Err(DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Unsupported BoundExprOp in bytecode unparse VM",
            ));
        }
    };
    let n: i128 = match val {
        DfdlValue::Byte(x) => i128::from(x),
        DfdlValue::Short(x) => i128::from(x),
        DfdlValue::Int(x) => i128::from(x),
        DfdlValue::Long(x) => i128::from(x),
        DfdlValue::UnsignedByte(x) => i128::from(x),
        DfdlValue::UnsignedShort(x) => i128::from(x),
        DfdlValue::UnsignedInt(x) => i128::from(x),
        DfdlValue::UnsignedLong(x) => i128::from(x),
        _ => return Err(bad()),
    };
    usize::try_from(n).map_err(|_| bad())
}

/// Formats an integer `ArenaValue` in base 10 with optional uniform grouping into a 32-byte stack buffer.
fn format_text_int_stack(
    buf: &mut [u8; 32],
    av: ArenaValue,
    simple_type: DfdlSimpleType,
    grouping_size: u8,
    grouping_sep: u8,
) -> DFDLResult<&[u8]> {
    let bad = || {
        DFDLError::new_static(
            DFDLErrorKind::Unparse,
            "Unparse Error: Value does not match delimited text integer type",
        )
    };
    let (neg, mut mag): (bool, u64) = match (simple_type, av) {
        (DfdlSimpleType::Byte, ArenaValue::Byte(v)) => (v < 0, u64::from(v.unsigned_abs())),
        (DfdlSimpleType::Short, ArenaValue::Short(v)) => (v < 0, u64::from(v.unsigned_abs())),
        (DfdlSimpleType::Int, ArenaValue::Int(v)) => (v < 0, u64::from(v.unsigned_abs())),
        (DfdlSimpleType::Long, ArenaValue::Long(v)) => (v < 0, v.unsigned_abs()),
        (DfdlSimpleType::UnsignedByte, ArenaValue::UnsignedByte(v)) => (false, u64::from(v)),
        (DfdlSimpleType::UnsignedShort, ArenaValue::UnsignedShort(v)) => (false, u64::from(v)),
        (DfdlSimpleType::UnsignedInt, ArenaValue::UnsignedInt(v)) => (false, u64::from(v)),
        (DfdlSimpleType::UnsignedLong, ArenaValue::UnsignedLong(v)) => (false, v),
        _ => return Err(bad()),
    };
    let mut pos = buf.len();
    let mut digits_in_group: u8 = 0;
    if mag == 0 {
        pos = pos.saturating_sub(1);
        if let Some(slot) = buf.get_mut(pos) {
            *slot = b'0';
        }
    } else {
        while mag > 0 {
            if grouping_size > 0 && digits_in_group == grouping_size {
                pos = pos.saturating_sub(1);
                if let Some(slot) = buf.get_mut(pos) {
                    *slot = grouping_sep;
                }
                digits_in_group = 0;
            }
            let d = (mag % 10) as u8;
            mag /= 10;
            pos = pos.saturating_sub(1);
            if let Some(slot) = buf.get_mut(pos) {
                *slot = b'0'.saturating_add(d);
            }
            digits_in_group = digits_in_group.saturating_add(1);
        }
    }
    if neg {
        pos = pos.saturating_sub(1);
        if let Some(slot) = buf.get_mut(pos) {
            *slot = b'-';
        }
    }
    buf.get(pos..).ok_or_else(bad)
}

/// Validates and writes a raw string slice under `Ascii`/`Utf8` encoding policy with zero alloc on ASCII/UTF-8.
fn write_encoded_bytes<BS: ByteSink + ?Sized>(
    writer: &mut dfdl_core::io::BitWriter<BS>,
    raw: &[u8],
    encoding: EncodingKind,
    replace_invalid: bool,
) -> DFDLResult<()> {
    if raw.is_ascii() {
        return writer.write_bytes(raw);
    }
    match encoding {
        EncodingKind::Ascii => {
            if !replace_invalid {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Unparse,
                    "Unparse Error: Non-ASCII character with encodingErrorPolicy='error'",
                ));
            }
            let s = core::str::from_utf8(raw).map_err(|_| {
                DFDLError::new_static(
                    DFDLErrorKind::Unparse,
                    "Unparse Error: Invalid UTF-8 string in InfosetArena",
                )
            })?;
            let mut stack = [b'?'; 64];
            let mut off = 0usize;
            for ch in s.chars() {
                if off == stack.len() {
                    writer.write_bytes(&stack)?;
                    off = 0;
                }
                if let Some(slot) = stack.get_mut(off) {
                    *slot = if ch.is_ascii() { ch as u8 } else { b'?' };
                }
                off = off.saturating_add(1);
            }
            if off > 0 {
                writer.write_bytes(stack.get(..off).unwrap_or(&[]))?;
            }
            Ok(())
        }
        EncodingKind::Utf8 => {
            if core::str::from_utf8(raw).is_ok() {
                writer.write_bytes(raw)
            } else {
                Err(DFDLError::new_static(
                    DFDLErrorKind::Unparse,
                    "Unparse Error: Invalid UTF-8 string in InfosetArena",
                ))
            }
        }
        _ => Err(DFDLError::new_static(
            DFDLErrorKind::InternalInvariant,
            "Unsupported encoding in bytecode unparse VM",
        )),
    }
}

/// Cold handler for `UnparseOp::UnparseDelimitedScalar`.
#[inline(never)]
fn handle_unparse_delimited_scalar<BS: ByteSink + ?Sized>(
    runner: &mut DirectArenaUnparser<'_, '_, BS>,
    arena: &InfosetArena,
    cursor: &mut ArenaChildCursor,
    qnames: &[dfdl_core::QName],
    fast_names: bool,
    qname_idx: u16,
    kind: BytecodeDelimScalarKind,
) -> DFDLResult<()> {
    let Some(expected_qname) = qnames.get(usize::from(qname_idx)) else {
        return Err(DFDLError::new_static(
            DFDLErrorKind::InternalInvariant,
            "Bytecode unparse VM qname_idx out of bounds",
        ));
    };
    let (_, node) = cursor.take(arena).ok_or_else(|| {
        DFDLError::new(
            DFDLErrorKind::Unparse,
            &format!(
                "Unparse Error: Missing expected delimited element '{}'",
                expected_qname.local_name
            ),
        )
    })?;
    let name_ok = if fast_names {
        node.name_id().0 == u32::from(qname_idx)
    } else {
        arena.node_name(node) == Some(expected_qname)
    };
    if !name_ok {
        return Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &format!(
                "Unparse Error: Expected element '{}', found '{}'",
                expected_qname.local_name,
                arena
                    .node_name(node)
                    .map_or("<unknown>", |n| n.local_name.as_str())
            ),
        ));
    }
    match kind {
        BytecodeDelimScalarKind::String {
            encoding,
            replace_invalid,
        } => match node.state {
            ArenaElementState::Empty => Ok(()),
            ArenaElementState::Value(ArenaValue::String(span)) => {
                let raw = arena.bytes_span(span);
                write_encoded_bytes(runner.writer, raw, encoding, replace_invalid)
            }
            _ => Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &format!(
                    "Unparse Error: Expected string value for '{}'",
                    expected_qname.local_name
                ),
            )),
        },
        BytecodeDelimScalarKind::TextInt {
            simple_type,
            grouping_size,
            grouping_sep,
            ..
        } => {
            let av = extract_arena_scalar(node, expected_qname)?;
            let mut stack = [0u8; 32];
            let formatted =
                format_text_int_stack(&mut stack, av, simple_type, grouping_size, grouping_sep)?;
            runner.writer.write_bytes(formatted)
        }
    }
}

/// Cold handler for `UnparseOp::UnparseDynLenString`.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn handle_unparse_dyn_len_string<BS: ByteSink + ?Sized>(
    runner: &mut DirectArenaUnparser<'_, '_, BS>,
    arena: &InfosetArena,
    cursor: &mut ArenaChildCursor,
    qnames: &[dfdl_core::QName],
    fast_names: bool,
    parent_id: ArenaNodeId,
    qname_idx: u16,
    length_expr_id: ExprId,
    encoding: EncodingKind,
    replace_invalid: bool,
    fill_byte: u8,
) -> DFDLResult<()> {
    let Some(expected_qname) = qnames.get(usize::from(qname_idx)) else {
        return Err(DFDLError::new_static(
            DFDLErrorKind::InternalInvariant,
            "Bytecode unparse VM qname_idx out of bounds",
        ));
    };
    let (_, node) = cursor.take(arena).ok_or_else(|| {
        DFDLError::new(
            DFDLErrorKind::Unparse,
            &format!(
                "Unparse Error: Missing expected element '{}'",
                expected_qname.local_name
            ),
        )
    })?;
    let name_ok = if fast_names {
        node.name_id().0 == u32::from(qname_idx)
    } else {
        arena.node_name(node) == Some(expected_qname)
    };
    if !name_ok {
        return Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &format!(
                "Unparse Error: Expected element '{}', found '{}'",
                expected_qname.local_name,
                arena
                    .node_name(node)
                    .map_or("<unknown>", |n| n.local_name.as_str())
            ),
        ));
    }
    let expected_len = eval_len_expr_on_arena(runner.schema, length_expr_id, arena, parent_id)?;
    let raw = match node.state {
        ArenaElementState::Empty => &[][..],
        ArenaElementState::Value(ArenaValue::String(span)) => arena.bytes_span(span),
        _ => {
            return Err(DFDLError::new(
                DFDLErrorKind::Unparse,
                &format!(
                    "Unparse Error: Expected string value for '{}'",
                    expected_qname.local_name
                ),
            ));
        }
    };
    if raw.len() > expected_len {
        return Err(DFDLError::new(
            DFDLErrorKind::Unparse,
            &format!(
                "Unparse Error: String '{}' length {} exceeds explicit length {}",
                expected_qname.local_name,
                raw.len(),
                expected_len
            ),
        ));
    }
    if raw.len() == expected_len && raw.is_ascii() {
        runner.writer.write_bytes(raw)
    } else {
        write_encoded_bytes(runner.writer, raw, encoding, replace_invalid)?;
        let rem = expected_len.saturating_sub(raw.len());
        if rem > 0 {
            let pad = [fill_byte; 64];
            let mut left = rem;
            while left > 0 {
                let take = left.min(pad.len());
                if let Some(s) = pad.get(..take) {
                    runner.writer.write_bytes(s)?;
                }
                left = left.saturating_sub(take);
            }
        }
        Ok(())
    }
}

/// Cold handler for `UnparseOp::CallGeneral`.
#[inline(never)]
fn handle_unparse_call_general<BS: ByteSink + ?Sized>(
    runner: &mut DirectArenaUnparser<'_, '_, BS>,
    arena: &InfosetArena,
    cursor: &mut ArenaChildCursor,
    term_id: NodeId,
    call_general: &mut Option<&mut UnparseCallGeneralFn<'_, BS>>,
) -> DFDLResult<()> {
    let (child_id, _) = cursor.take(arena).ok_or_else(|| {
        DFDLError::new_static(
            DFDLErrorKind::Unparse,
            "Unparse Error: Missing arena subtree for CallGeneral",
        )
    })?;
    let elem = arena.materialize_subtree(child_id)?;
    let mut wrapper = InfosetElement::complex(dfdl_core::QName::local("_"));
    wrapper
        .children
        .push(dfdl_core::infoset::InfosetNode::Element(elem));
    let Some(cb) = call_general.as_deref_mut() else {
        return Err(DFDLError::new_static(
            DFDLErrorKind::InternalInvariant,
            "Bytecode unparse VM encountered CallGeneral without callback",
        ));
    };
    cb(runner, term_id, &wrapper)
}

/// Cold error helpers keeping `alloc::fmt` / `String` temporaries off the hot VM stack frame.
#[cold]
#[inline(never)]
fn err_missing_elem(kind: &'static str, expected: &str) -> DFDLError {
    DFDLError::new(
        DFDLErrorKind::Unparse,
        &format!("Unparse Error: Missing expected {kind} '{expected}'"),
    )
}

#[cold]
#[inline(never)]
fn err_unexpected_elem(expected: &str, found: &str) -> DFDLError {
    DFDLError::new(
        DFDLErrorKind::Unparse,
        &format!("Unparse Error: Expected element '{expected}', found '{found}'"),
    )
}

#[cold]
#[inline(never)]
fn err_trailing_children(name: &str) -> DFDLError {
    DFDLError::new(
        DFDLErrorKind::Unparse,
        &format!("Unparse Error: Unconsumed trailing children in complex element '{name}'"),
    )
}

#[cold]
#[inline(never)]
fn err_complex_overflow(name: &str, written: usize, exp_bits: usize) -> DFDLError {
    DFDLError::new(
        DFDLErrorKind::Unparse,
        &format!(
            "Unparse Error: Complex element '{name}' wrote {written} bits exceeding explicit length {exp_bits} bits"
        ),
    )
}

#[cold]
#[inline(never)]
fn err_choice_no_match(name: &str) -> DFDLError {
    DFDLError::new(
        DFDLErrorKind::Unparse,
        &format!("Unparse Error: Choice element '{name}' did not match any branch"),
    )
}

#[cold]
#[inline(never)]
fn err_loop_missing_required(name: &str, min_occurs: u32) -> DFDLError {
    DFDLError::new(
        DFDLErrorKind::Unparse,
        &format!(
            "Unparse Error: Required element '{name}' (minOccurs={min_occurs}) missing from infoset"
        ),
    )
}

#[cold]
#[inline(never)]
fn err_loop_too_few(name: &str, min_occurs: u32, found: usize) -> DFDLError {
    DFDLError::new(
        DFDLErrorKind::Unparse,
        &format!(
            "Unparse Error: Element '{name}' expected at least {min_occurs} occurrences, found {found}"
        ),
    )
}

/// Executes a compiled `LinearBytecodePlan::unparse_ops` tape directly from `arena`.
pub(super) fn run_unparse_bytecode<BS: ByteSink + ?Sized>(
    runner: &mut DirectArenaUnparser<'_, '_, BS>,
    plan: &LinearBytecodePlan,
    arena: &InfosetArena,
    root_arena_id: ArenaNodeId,
    call_general: Option<&mut UnparseCallGeneralFn<'_, BS>>,
) -> DFDLResult<()> {
    if usize::from(plan.max_unparse_frame_depth) <= SHALLOW_VM_FRAMES
        && usize::from(plan.max_unparse_loop_depth) <= SHALLOW_VM_LOOPS
    {
        let mut frames = [EMPTY_FRAME; SHALLOW_VM_FRAMES];
        let mut loops = [EMPTY_LOOP; SHALLOW_VM_LOOPS];
        run_unparse_bytecode_inner(
            runner,
            plan,
            arena,
            root_arena_id,
            call_general,
            &mut frames,
            &mut loops,
        )
    } else {
        run_unparse_bytecode_deep(runner, plan, arena, root_arena_id, call_general)
    }
}

/// Cold deep-stack trampoline for schemas exceeding shallow unparse frame/loop budgets.
#[cold]
#[inline(never)]
fn run_unparse_bytecode_deep<BS: ByteSink + ?Sized>(
    runner: &mut DirectArenaUnparser<'_, '_, BS>,
    plan: &LinearBytecodePlan,
    arena: &InfosetArena,
    root_arena_id: ArenaNodeId,
    call_general: Option<&mut UnparseCallGeneralFn<'_, BS>>,
) -> DFDLResult<()> {
    let mut frames = [EMPTY_FRAME; MAX_BYTECODE_VM_FRAMES];
    let mut loops = [EMPTY_LOOP; MAX_BYTECODE_VM_LOOPS];
    run_unparse_bytecode_inner(
        runner,
        plan,
        arena,
        root_arena_id,
        call_general,
        &mut frames,
        &mut loops,
    )
}

/// Shared unparse bytecode VM loop operating on caller-sized `frames` and `loops` slices.
#[inline(never)]
fn run_unparse_bytecode_inner<BS: ByteSink + ?Sized>(
    runner: &mut DirectArenaUnparser<'_, '_, BS>,
    plan: &LinearBytecodePlan,
    arena: &InfosetArena,
    root_arena_id: ArenaNodeId,
    mut call_general: Option<&mut UnparseCallGeneralFn<'_, BS>>,
    frames: &mut [UnparseComplexFrame],
    loops: &mut [UnparseLoopFrame],
) -> DFDLResult<()> {
    let ops = plan.unparse_ops.as_ref();
    let qnames = plan.qnames.as_ref();
    // Single pointer check enabling O(1) integer `ArenaNameId` comparisons across the whole message.
    let fast_names = arena.is_bound_to_qnames(&plan.qnames);

    let mut pc: usize = 0;
    let mut is_root_pending = true;
    let mut parent_id = root_arena_id;
    let mut cursor = ArenaChildCursor::of_parent(arena, root_arena_id);
    let mut fsp: usize = 0;
    let mut lsp: usize = 0;

    while let Some(op) = ops.get(pc) {
        pc = pc.saturating_add(1);
        match *op {
            UnparseOp::Halt => return Ok(()),
            UnparseOp::Jump(target) => {
                pc = target as usize;
            }
            UnparseOp::WriteByte { byte } => {
                runner.writer.write_bytes(&[byte])?;
            }
            UnparseOp::WriteNl { output_nl } => {
                let bytes: &[u8] = match output_nl {
                    BytecodeNewLine::Lf => b"\n",
                    BytecodeNewLine::CrLf => b"\r\n",
                    BytecodeNewLine::Cr => b"\r",
                };
                runner.writer.write_bytes(bytes)?;
            }
            UnparseOp::SkipInputValueCalc { qname_idx } => {
                if let Some((_, cnode)) = cursor.peek(arena) {
                    let matches = if fast_names {
                        cnode.name_id().0 == u32::from(qname_idx)
                    } else {
                        qnames
                            .get(usize::from(qname_idx))
                            .is_some_and(|q| arena.node_name(cnode) == Some(q))
                    };
                    if matches {
                        let _ = cursor.take(arena);
                    }
                }
            }
            UnparseOp::UnparseDelimitedScalar {
                qname_idx, kind, ..
            } => {
                handle_unparse_delimited_scalar(
                    runner,
                    arena,
                    &mut cursor,
                    qnames,
                    fast_names,
                    qname_idx,
                    kind,
                )?;
            }
            UnparseOp::UnparseDynLenString {
                qname_idx,
                length_expr_id,
                encoding,
                replace_invalid,
                fill_byte,
                ..
            } => {
                handle_unparse_dyn_len_string(
                    runner,
                    arena,
                    &mut cursor,
                    qnames,
                    fast_names,
                    parent_id,
                    qname_idx,
                    length_expr_id,
                    encoding,
                    replace_invalid,
                    fill_byte,
                )?;
            }
            UnparseOp::ApplyFraming {
                align_bits,
                skip_bits,
                fill_byte,
                bit_order,
            } => {
                runner.arena_apply_left_framing(usize::from(align_bits), fill_byte, bit_order)?;
                if skip_bits > 0 {
                    write_fill_padding(runner.writer, u64::from(fill_byte), skip_bits as usize)?;
                }
            }
            UnparseOp::WriteInitiator { term_id, delim_id } => {
                let Some(term) = runner.schema.semantic_term(term_id) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Bytecode unparse VM missing WriteInitiator term",
                    ));
                };
                if term.framing.initiator == DelimiterKind::Static(delim_id) {
                    runner.arena_write_initiator(term)?;
                }
            }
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
                if fsp >= frames.len() || runner.current_nesting_depth >= runner.max_nesting_depth {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::ImplementationLimit,
                        "Implementation Limit Exceeded: nesting depth exceeded in bytecode unparse VM",
                    ));
                }
                let Some(expected_qname) = qnames.get(usize::from(qname_idx)) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Bytecode unparse VM qname_idx out of bounds",
                    ));
                };
                let (elem_id, elem_node) = if is_root_pending {
                    is_root_pending = false;
                    let Some(node) = arena.node(root_arena_id) else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Unparse,
                            "Unparse Error: Root ArenaNode missing",
                        ));
                    };
                    (root_arena_id, node)
                } else {
                    cursor.take(arena).ok_or_else(|| {
                        err_missing_elem("complex element", &expected_qname.local_name)
                    })?
                };
                let name_ok = if fast_names {
                    elem_node.name_id().0 == u32::from(qname_idx)
                } else {
                    arena.node_name(elem_node) == Some(expected_qname)
                };
                if !name_ok {
                    return Err(err_unexpected_elem(
                        &expected_qname.local_name,
                        arena
                            .node_name(elem_node)
                            .map_or("<unknown>", |n| n.local_name.as_str()),
                    ));
                }
                runner.arena_apply_left_framing(usize::from(align_bits), fill_byte, bit_order)?;
                if leading_skip_bits > 0 {
                    write_fill_padding(
                        runner.writer,
                        u64::from(fill_byte),
                        leading_skip_bits as usize,
                    )?;
                }
                if initiator.is_some() {
                    let Some(term) = runner.schema.semantic_term(term_id) else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Bytecode unparse VM missing EnterComplex term",
                        ));
                    };
                    runner.arena_write_initiator(term)?;
                }
                let start_bit = runner.writer.position().0;
                if let Some(slot) = frames.get_mut(fsp) {
                    *slot = UnparseComplexFrame {
                        prev_cursor: cursor,
                        prev_parent: parent_id,
                        start_bit,
                        expected_bits: expected_bits.unwrap_or(IMPLICIT_BITS),
                        bit_order,
                    };
                }
                fsp = fsp.saturating_add(1);
                parent_id = elem_id;
                cursor = ArenaChildCursor::of_parent(arena, elem_id);
                runner.current_nesting_depth = runner.current_nesting_depth.saturating_add(1);
            }
            UnparseOp::ExitComplex {
                qname_idx,
                trailing_skip_bits,
                fill_byte,
            } => {
                let Some(next_fsp) = fsp.checked_sub(1) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Bytecode unparse VM frame stack underflow",
                    ));
                };
                fsp = next_fsp;
                let Some(&frame) = frames.get(fsp) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Bytecode unparse VM missing complex frame",
                    ));
                };
                runner.current_nesting_depth = runner.current_nesting_depth.saturating_sub(1);
                let Some(qname) = qnames.get(usize::from(qname_idx)) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Bytecode unparse VM ExitComplex qname_idx out of bounds",
                    ));
                };
                if cursor.peek(arena).is_some() {
                    return Err(err_trailing_children(&qname.local_name));
                }
                if frame.expected_bits != IMPLICIT_BITS {
                    let exp_bits = frame.expected_bits as usize;
                    let written = runner.writer.position().0.saturating_sub(frame.start_bit);
                    if written > exp_bits {
                        return Err(err_complex_overflow(&qname.local_name, written, exp_bits));
                    }
                    if written < exp_bits {
                        runner.ensure_bit_order(frame.bit_order)?;
                        write_fill_padding(
                            runner.writer,
                            u64::from(fill_byte),
                            exp_bits.saturating_sub(written),
                        )?;
                    }
                }
                if trailing_skip_bits > 0 {
                    write_fill_padding(
                        runner.writer,
                        u64::from(fill_byte),
                        trailing_skip_bits as usize,
                    )?;
                }
                parent_id = frame.prev_parent;
                cursor = frame.prev_cursor;
            }
            UnparseOp::RunFixedBinarySeq {
                seq_term_id,
                name_table_idx,
            } => {
                let Some(term) = runner.schema.semantic_term(seq_term_id) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Bytecode unparse VM missing RunFixedBinarySeq term",
                    ));
                };
                let SemanticTermKind::Sequence(seq) = &term.kind else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Bytecode unparse VM RunFixedBinarySeq expected sequence",
                    ));
                };
                let Some(ref fb) = seq.fixed_binary else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Bytecode unparse VM RunFixedBinarySeq missing FixedBinarySequencePlan",
                    ));
                };
                if runner
                    .writer
                    .position()
                    .0
                    .is_multiple_of(fb.required_alignment_bits)
                {
                    let tbl = usize::from(name_table_idx);
                    let step_name_ids = if fast_names {
                        plan.fixed_seq_name_ids
                            .get(tbl)
                            .map(alloc::boxed::Box::as_ref)
                    } else {
                        None
                    };
                    let fused_ops = if fast_names {
                        plan.fixed_seq_fused_ops
                            .get(tbl)
                            .map(alloc::boxed::Box::as_ref)
                    } else {
                        None
                    };
                    runner.arena_unparse_fixed_binary_seq(
                        fb,
                        step_name_ids,
                        fused_ops,
                        term.framing.fill_byte,
                        arena,
                        &mut cursor,
                    )?;
                    runner.fused_sequence_hits = runner.fused_sequence_hits.saturating_add(1);
                } else {
                    for mp in &seq.members {
                        runner.arena_unparse_term(mp.member_id, arena, parent_id, &mut cursor)?;
                    }
                }
            }
            UnparseOp::UnparseSimpleElement { term_id, qname_idx } => {
                let Some(term) = runner.schema.semantic_term(term_id) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Bytecode unparse VM missing UnparseSimpleElement term",
                    ));
                };
                let SemanticTermKind::SimpleElement {
                    simple_type, codec, ..
                } = &term.kind
                else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Bytecode unparse VM UnparseSimpleElement expected simple element",
                    ));
                };
                let Some(expected_qname) = qnames.get(usize::from(qname_idx)) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Bytecode unparse VM qname_idx out of bounds",
                    ));
                };
                // Handle `dfdl:outputValueCalc="{ fn:count(../<local>) }"` identically to `arena_unparse_simple_member`.
                if let Some(local) = runner
                    .schema
                    .term_expr_ast(term.id, ExprOrigin::OutputValueCalc)
                    .and_then(extract_ovc_count_sibling_local)
                {
                    let counted = count_parent_siblings(arena, parent_id, local);
                    let computed = usize_to_arena_int(counted, *simple_type).ok_or_else(|| {
                        DFDLError::new_static(
                            DFDLErrorKind::Unparse,
                            "Unparse Error: fn:count result out of range for target OVC integer type",
                        )
                    })?;
                    if let Some((_, cnode)) = cursor.peek(arena) {
                        let matches = if fast_names {
                            cnode.name_id().0 == u32::from(qname_idx)
                        } else {
                            arena.node_name(cnode) == Some(expected_qname)
                        };
                        if matches {
                            let _ = cursor.take(arena);
                        }
                    }
                    runner.arena_encode_simple_element_value(term, codec, arena, computed)?;
                    continue;
                }
                let (_, node) = if is_root_pending {
                    is_root_pending = false;
                    let Some(root_node) = arena.node(root_arena_id) else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Unparse,
                            "Unparse Error: Root ArenaNode missing",
                        ));
                    };
                    (root_arena_id, root_node)
                } else {
                    cursor.take(arena).ok_or_else(|| {
                        err_missing_elem("simple element", &expected_qname.local_name)
                    })?
                };
                let av = extract_arena_scalar(node, expected_qname)?;
                runner.arena_encode_simple_element_value(term, codec, arena, av)?;
            }
            UnparseOp::ChoiceSelect {
                choice_term_id,
                table_idx,
            } => {
                let Some((_, next_node)) = cursor.peek(arena) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::Unparse,
                        "Unparse Error: Missing element for xs:choice",
                    ));
                };
                let Some(tbl) = plan.unparse_choice_tables.get(usize::from(table_idx)) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Bytecode unparse VM ChoiceSelect table out of bounds",
                    ));
                };
                // Fast O(branches) integer ID dispatch when every branch has a distinct QName ID.
                if fast_names && tbl.entries.iter().all(|e| e.first_qname_idx.is_some()) {
                    let nid = next_node.name_id().0;
                    if let Some(entry) = tbl
                        .entries
                        .iter()
                        .find(|e| e.first_qname_idx.map(u32::from) == Some(nid))
                    {
                        pc = entry.target_pc as usize;
                        continue;
                    }
                    let next_name = arena
                        .node_name(next_node)
                        .map_or("<unknown>", |n| n.local_name.as_str());
                    return Err(err_choice_no_match(next_name));
                }
                let Some(term) = runner.schema.semantic_term(choice_term_id) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Bytecode unparse VM missing ChoiceSelect term",
                    ));
                };
                let SemanticTermKind::Choice(ch) = &term.kind else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Bytecode unparse VM ChoiceSelect expected choice",
                    ));
                };
                let next_name = arena.node_name(next_node).ok_or_else(|| {
                    DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "InfosetArena node ArenaNameId out of bounds",
                    )
                })?;
                let branch_id = match ch.select_unparse_branch(next_name) {
                    Some(dfdl_sir::semantic::ChoiceUnparseMatch::Unique(id)) => id,
                    Some(dfdl_sir::semantic::ChoiceUnparseMatch::Ambiguous {
                        first_branch,
                        ..
                    }) => first_branch,
                    None => {
                        return Err(err_choice_no_match(&next_name.local_name));
                    }
                };
                let Some(entry) = tbl.entries.iter().find(|e| e.branch_id == branch_id) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Bytecode unparse VM ChoiceSelect target missing",
                    ));
                };
                pc = entry.target_pc as usize;
            }
            UnparseOp::LoopFixedBegin {
                count,
                term_id,
                end_pc,
                ..
            } => {
                if let Some(term) = runner.schema.semantic_term(term_id) {
                    if let SemanticTermKind::SimpleElement { occurrence, .. }
                    | SemanticTermKind::ComplexElement { occurrence, .. } = &term.kind
                    {
                        runner.push_arena_occurs_validation(term, occurrence, count as usize);
                    }
                }
                if count == 0 {
                    pc = end_pc as usize;
                    continue;
                }
                if lsp >= loops.len() {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::ImplementationLimit,
                        "Implementation Limit Exceeded: loop stack overflow in bytecode unparse VM",
                    ));
                }
                if let Some(slot) = loops.get_mut(lsp) {
                    *slot = UnparseLoopFrame {
                        done: 0,
                        target: count,
                    };
                }
                lsp = lsp.saturating_add(1);
            }
            UnparseOp::LoopArenaCountBegin {
                term_id,
                qname_idx,
                min_occurs,
                max_occurs,
                is_expr_array,
                end_pc,
            } => {
                let Some(expected_qname) = qnames.get(usize::from(qname_idx)) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Bytecode unparse VM qname_idx out of bounds",
                    ));
                };
                let max_limit = if is_expr_array {
                    usize::MAX
                } else {
                    max_occurs.map_or(usize::MAX, |m| m as usize)
                };
                let mut scan = cursor;
                let mut cnt: usize = 0;
                while cnt < max_limit {
                    let Some((_, node)) = scan.peek(arena) else {
                        break;
                    };
                    let matches = if fast_names {
                        node.name_id().0 == u32::from(qname_idx)
                    } else {
                        arena.node_name(node) == Some(expected_qname)
                    };
                    if !matches {
                        break;
                    }
                    if matches!(node.state, ArenaElementState::Absent) {
                        // Consume leading `Absent` sentinel so trailing-child checks stay exact.
                        if cnt == 0 {
                            let _ = cursor.take(arena);
                        }
                        break;
                    }
                    cnt = cnt.saturating_add(1);
                    let _ = scan.take(arena);
                }
                if is_expr_array {
                    if cnt == 0 && min_occurs > 0 {
                        return Err(err_loop_missing_required(
                            &expected_qname.local_name,
                            min_occurs,
                        ));
                    }
                    if let Some(term) = runner.schema.semantic_term(term_id) {
                        if let SemanticTermKind::SimpleElement { occurrence, .. }
                        | SemanticTermKind::ComplexElement { occurrence, .. } = &term.kind
                        {
                            runner.push_arena_occurs_validation(term, occurrence, cnt);
                        }
                    }
                } else if cnt < min_occurs as usize {
                    return Err(err_loop_too_few(
                        &expected_qname.local_name,
                        min_occurs,
                        cnt,
                    ));
                }
                let cnt_u32 = u32::try_from(cnt).unwrap_or(u32::MAX);
                if cnt_u32 == 0 {
                    pc = end_pc as usize;
                    continue;
                }
                if lsp >= loops.len() {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::ImplementationLimit,
                        "Implementation Limit Exceeded: loop stack overflow in bytecode unparse VM",
                    ));
                }
                if let Some(slot) = loops.get_mut(lsp) {
                    *slot = UnparseLoopFrame {
                        done: 0,
                        target: cnt_u32,
                    };
                }
                lsp = lsp.saturating_add(1);
            }
            UnparseOp::LoopEnd { begin_pc } => {
                let Some(idx) = lsp.checked_sub(1) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Bytecode unparse VM loop stack underflow",
                    ));
                };
                let Some(frame) = loops.get_mut(idx) else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::InternalInvariant,
                        "Bytecode unparse VM missing loop frame",
                    ));
                };
                frame.done = frame.done.saturating_add(1);
                if frame.done < frame.target {
                    pc = (begin_pc as usize).saturating_add(1);
                } else {
                    lsp = idx;
                }
            }
            UnparseOp::CallGeneral { term_id } => {
                handle_unparse_call_general(
                    runner,
                    arena,
                    &mut cursor,
                    term_id,
                    &mut call_general,
                )?;
            }
        }
    }
    Err(DFDLError::new_static(
        DFDLErrorKind::InternalInvariant,
        "Bytecode unparse VM reached end of instruction stream without Halt",
    ))
}
