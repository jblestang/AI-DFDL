//! Iterative stack-based bytecode VM executing `LinearBytecodePlan::parse_ops` against
//! `InfosetArena`.
//!
//! Executes fixed binary sequences, lookAhead `xs:choice`, delimited text sequences (e.g., CSV),
//! dynamic expressions (`inputValueCalc`, dynamic explicit string lengths, expression array
//! counts), and speculative `xs:choice` with `ArenaCheckpoint` PoU rollback and expression
//! discriminators — all with compact fixed stack arrays and zero steady-state heap allocations.
//!
//! For hybrid schemas containing `CallGeneral` escape ops, delegates those self-contained
//! subtrees to a scoped `ParserEngine` sharing the live `BitReader` and ingests the resulting
//! subtree into the active arena parent.

extern crate alloc;
use alloc::format;
use alloc::string::String;

use dfdl_core::encoding::EncodingKind;
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::{
    ArenaCheckpoint, ArenaNameId, ArenaNodeId, ArenaValue, DfdlSimpleType, DfdlValue, InfosetArena,
};
use dfdl_core::io::traits::{ByteSource, Checkpoint};
use dfdl_expression::{eval_expr_program_on_arena, eval_xpath_ebv};
use dfdl_kernel::shared::binary_scalar::decode_fixed_ascii_bytes;
use dfdl_sir::semantic::bytecode::{
    BytecodeDelimScalarKind, LinearBytecodePlan, ParseOp, MAX_BYTECODE_VM_FRAMES,
    MAX_BYTECODE_VM_LOOPS, MAX_BYTECODE_VM_POUS,
};
use dfdl_sir::semantic::{
    BoundExprOp, DelimiterKind, ExprId, SemanticSchema, SemanticTerm, SemanticTermKind,
};
use dfdl_sir::types::{NodeId, OccursCountKind};

use super::arena::{push_arena_scalar_validation, DirectArenaParser};

/// Active complex-element frame pushed by `ParseOp::EnterComplex` (compact 32-byte layout).
#[derive(Clone, Copy)]
struct ParseComplexFrame {
    /// Content start bit offset (after alignment and initiator).
    start_bit: usize,
    /// Outer `BitReader` bit limit value when `limit_state == 2`.
    prev_limit_val: usize,
    /// Arena parent node index active before entering this complex element (`ARENA_NONE` at root).
    prev_parent: u32,
    /// Arena node index allocated for this complex element.
    elem_id: u32,
    /// Optional explicit-length content ceiling in bits (`IMPLICIT_BITS` sentinel means implicit).
    expected_bits: u32,
    /// Bit-limit restoration tag: `0` = unchanged, `1` = restore `None`, `2` = restore `Some(prev_limit_val)`.
    limit_state: u8,
    /// Effective bit order used for trailing explicit-frame fill skipping.
    bit_order: dfdl_core::io::traits::BitOrder,
}

/// Sentinel encoding an implicit-length complex frame without `Option` tag overhead.
const IMPLICIT_BITS: u32 = u32::MAX;

/// Stack frame capacity for shallow PoU-free schemas (W1/W2a/W2b/W3/W4).
const SHALLOW_VM_FRAMES: usize = 4;

/// Loop frame capacity for shallow PoU-free schemas (W1/W2a/W2b/W3/W4).
const SHALLOW_VM_LOOPS: usize = 2;

/// Blank frame initializer keeping the VM stack compact without `Option` discriminants.
const EMPTY_FRAME: ParseComplexFrame = ParseComplexFrame {
    start_bit: 0,
    prev_limit_val: 0,
    prev_parent: dfdl_core::infoset::ARENA_NONE,
    elem_id: 0,
    expected_bits: IMPLICIT_BITS,
    limit_state: 0,
    bit_order: dfdl_core::io::traits::BitOrder::MostSignificantBitFirst,
};

/// Active loop frame pushed by `LoopFixedBegin`, `LoopExprBegin`, or `LoopDotPatternBegin`.
#[derive(Clone, Copy)]
struct ParseLoopFrame {
    /// Number of iterations completed so far.
    done: u32,
    /// Maximum iterations allowed (`u32::MAX` for unbounded dot-pattern loops).
    max_iters: u32,
    /// Minimum required iterations for dot-pattern loops.
    min_occurs: u32,
    /// `true` when this loop probes `testPattern="."` before each occurrence.
    is_dot_pattern: bool,
    /// Owning term `NodeId` (used by dot-pattern probing and bounds diagnostics).
    term_id: NodeId,
}

/// Blank loop initializer keeping the VM loop stack compact without `Option` discriminants.
const EMPTY_LOOP: ParseLoopFrame = ParseLoopFrame {
    done: 0,
    max_iters: 0,
    min_occurs: 0,
    is_dot_pattern: false,
    term_id: NodeId(0),
};

/// Speculative Point-of-Uncertainty frame pushed by `ParseOp::PushPoU`.
#[derive(Clone, Copy)]
struct ParsePoUFrame {
    /// Arena O(1) rollback snapshot.
    arena_cp: ArenaCheckpoint,
    /// Bitstream rollback checkpoint.
    reader_cp: Checkpoint,
    /// Active bitstream `bit_limit` before entering this branch.
    bit_limit: Option<usize>,
    /// Complex-element frame stack pointer on entry.
    fsp: usize,
    /// Loop frame stack pointer on entry.
    lsp: usize,
    /// Active parent `ArenaNodeId` on entry.
    parent_id: Option<ArenaNodeId>,
    /// Last pushed `ArenaNodeId` on entry.
    last_pushed_id: Option<ArenaNodeId>,
    /// Active element nesting depth on entry.
    nesting_depth: u16,
    /// Bytecode PC to jump to on recoverable branch failure.
    fail_pc: u32,
    /// Set to `true` once a discriminator inside this PoU evaluates to true.
    discriminated: bool,
}

/// Callback invoked for hybrid `ParseOp::CallGeneral` subtrees.
type CallGeneralFn<'c, B> =
    dyn FnMut(&mut DirectArenaParser<'_, '_, B>, NodeId, &mut InfosetArena) -> DFDLResult<()> + 'c;

/// Evaluates a compiled `ExprId` directly against `arena` without allocating `InfosetDocument`.
fn eval_compiled_on_arena(
    schema: &SemanticSchema,
    expr_id: ExprId,
    arena: &InfosetArena,
    parent_id: Option<ArenaNodeId>,
    self_id: Option<ArenaNodeId>,
) -> DFDLResult<DfdlValue> {
    let Some(entry) = schema.expr_entry(expr_id) else {
        return Err(DFDLError::new_static(
            DFDLErrorKind::InternalInvariant,
            "Bytecode VM missing ExprId entry",
        ));
    };
    let policy = schema.unqualified_path_step_policy();
    match &entry.bound_op {
        Some(BoundExprOp::Literal(v)) => Ok(v.clone()),
        Some(BoundExprOp::SelfEqLiteral(lit)) => {
            let Some(sid) = self_id else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Bytecode VM SelfEqLiteral missing self_id",
                ));
            };
            let Some(node) = arena.node(sid) else {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::InternalInvariant,
                    "Bytecode VM SelfEqLiteral node missing",
                ));
            };
            let dfdl_core::infoset::ArenaElementState::Value(ref av) = node.state else {
                return Ok(DfdlValue::Boolean(false));
            };
            // Zero-allocation fast path for fixed-width integer vs numeric literal comparisons
            // (avoids cloning `lit` or calling `try_to_dfdl_value` on speculative choice branches).
            let lhs_int: Option<i128> = match av {
                ArenaValue::Byte(v) => Some(i128::from(*v)),
                ArenaValue::Short(v) => Some(i128::from(*v)),
                ArenaValue::Int(v) => Some(i128::from(*v)),
                ArenaValue::Long(v) => Some(i128::from(*v)),
                ArenaValue::UnsignedByte(v) => Some(i128::from(*v)),
                ArenaValue::UnsignedShort(v) => Some(i128::from(*v)),
                ArenaValue::UnsignedInt(v) => Some(i128::from(*v)),
                ArenaValue::UnsignedLong(v) => Some(i128::from(*v)),
                _ => None,
            };
            if let Some(lhs) = lhs_int {
                let rhs_int: Option<i128> = match lit {
                    DfdlValue::Byte(v) => Some(i128::from(*v)),
                    DfdlValue::Short(v) => Some(i128::from(*v)),
                    DfdlValue::Int(v) => Some(i128::from(*v)),
                    DfdlValue::Long(v) => Some(i128::from(*v)),
                    DfdlValue::UnsignedByte(v) => Some(i128::from(*v)),
                    DfdlValue::UnsignedShort(v) => Some(i128::from(*v)),
                    DfdlValue::UnsignedInt(v) => Some(i128::from(*v)),
                    DfdlValue::UnsignedLong(v) => Some(i128::from(*v)),
                    DfdlValue::Decimal(s) => s.trim().parse::<i128>().ok(),
                    _ => None,
                };
                if let Some(rhs) = rhs_int {
                    return Ok(DfdlValue::Boolean(lhs == rhs));
                }
            }
            let val = arena.try_to_dfdl_value(av)?;
            let eq = dfdl_expression::operators::eval_binary_with_kind(
                dfdl_core::expr::ast::BinaryOp::Eq,
                val,
                lit.clone(),
                DFDLErrorKind::Parse,
            )?;
            Ok(eq)
        }
        Some(BoundExprOp::Bytecode(prog)) => {
            match eval_expr_program_on_arena(prog, arena, parent_id, self_id, policy)? {
                Some(v) => Ok(v),
                None => Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: Expression evaluation failed on InfosetArena",
                )),
            }
        }
        _ => Err(DFDLError::new_static(
            DFDLErrorKind::InternalInvariant,
            "Unsupported BoundExprOp in bytecode VM",
        )),
    }
}

/// Converts a scalar `DfdlValue` into a compact `ArenaValue` coerced to `simple_type`.
fn coerce_dfdl_to_arena_scalar(
    val: &DfdlValue,
    simple_type: DfdlSimpleType,
) -> DFDLResult<ArenaValue> {
    let as_i128 = |v: &DfdlValue| -> Option<i128> {
        match v {
            DfdlValue::Byte(x) => Some(i128::from(*x)),
            DfdlValue::Short(x) => Some(i128::from(*x)),
            DfdlValue::Int(x) => Some(i128::from(*x)),
            DfdlValue::Long(x) => Some(i128::from(*x)),
            DfdlValue::UnsignedByte(x) => Some(i128::from(*x)),
            DfdlValue::UnsignedShort(x) => Some(i128::from(*x)),
            DfdlValue::UnsignedInt(x) => Some(i128::from(*x)),
            DfdlValue::UnsignedLong(x) => Some(i128::from(*x)),
            DfdlValue::Decimal(s) => s.trim().parse::<i128>().ok(),
            _ => None,
        }
    };
    let bad = || {
        DFDLError::new_static(
            DFDLErrorKind::Parse,
            "Parse Error: Calculated value out of range or wrong type",
        )
    };
    match simple_type {
        DfdlSimpleType::Byte => i8::try_from(as_i128(val).ok_or_else(bad)?)
            .map(ArenaValue::Byte)
            .map_err(|_| bad()),
        DfdlSimpleType::Short => i16::try_from(as_i128(val).ok_or_else(bad)?)
            .map(ArenaValue::Short)
            .map_err(|_| bad()),
        DfdlSimpleType::Int => i32::try_from(as_i128(val).ok_or_else(bad)?)
            .map(ArenaValue::Int)
            .map_err(|_| bad()),
        DfdlSimpleType::Long => i64::try_from(as_i128(val).ok_or_else(bad)?)
            .map(ArenaValue::Long)
            .map_err(|_| bad()),
        DfdlSimpleType::UnsignedByte => u8::try_from(as_i128(val).ok_or_else(bad)?)
            .map(ArenaValue::UnsignedByte)
            .map_err(|_| bad()),
        DfdlSimpleType::UnsignedShort => u16::try_from(as_i128(val).ok_or_else(bad)?)
            .map(ArenaValue::UnsignedShort)
            .map_err(|_| bad()),
        DfdlSimpleType::UnsignedInt => u32::try_from(as_i128(val).ok_or_else(bad)?)
            .map(ArenaValue::UnsignedInt)
            .map_err(|_| bad()),
        DfdlSimpleType::UnsignedLong => u64::try_from(as_i128(val).ok_or_else(bad)?)
            .map(ArenaValue::UnsignedLong)
            .map_err(|_| bad()),
        DfdlSimpleType::Boolean => match val {
            DfdlValue::Boolean(b) => Ok(ArenaValue::Boolean(*b)),
            _ => Err(bad()),
        },
        DfdlSimpleType::Float => match val {
            DfdlValue::Float(f) => Ok(ArenaValue::Float(*f)),
            _ => Err(bad()),
        },
        DfdlSimpleType::Double => match val {
            DfdlValue::Double(d) => Ok(ArenaValue::Double(*d)),
            _ => Err(bad()),
        },
        _ => Err(bad()),
    }
}

/// Converts a scalar `DfdlValue` to a non-negative `usize` byte length.
fn dfdl_value_to_len_usize(val: &DfdlValue) -> DFDLResult<usize> {
    let bad = || {
        DFDLError::new_static(
            DFDLErrorKind::Parse,
            "Parse Error: Dynamic length expression must yield a non-negative integer",
        )
    };
    let n: i128 = match val {
        DfdlValue::Byte(x) => i128::from(*x),
        DfdlValue::Short(x) => i128::from(*x),
        DfdlValue::Int(x) => i128::from(*x),
        DfdlValue::Long(x) => i128::from(*x),
        DfdlValue::UnsignedByte(x) => i128::from(*x),
        DfdlValue::UnsignedShort(x) => i128::from(*x),
        DfdlValue::UnsignedInt(x) => i128::from(*x),
        DfdlValue::UnsignedLong(x) => i128::from(*x),
        DfdlValue::Decimal(s) => s.trim().parse::<i128>().ok().ok_or_else(bad)?,
        _ => return Err(bad()),
    };
    usize::try_from(n).map_err(|_| bad())
}

/// Parses a base-10 integer slice (with optional uniform grouping separator) directly into `ArenaValue`.
fn parse_delim_text_int(
    raw: &[u8],
    simple_type: DfdlSimpleType,
    lax: bool,
    grouping_size: u8,
    grouping_sep: u8,
) -> DFDLResult<ArenaValue> {
    let bad = || {
        DFDLError::new_static(
            DFDLErrorKind::Parse,
            "Parse Error: Invalid text integer in delimited bytecode VM",
        )
    };
    if raw.is_empty() {
        return Err(bad());
    }
    let is_unsigned = matches!(
        simple_type,
        DfdlSimpleType::UnsignedByte
            | DfdlSimpleType::UnsignedShort
            | DfdlSimpleType::UnsignedInt
            | DfdlSimpleType::UnsignedLong
    );
    let mut i = 0usize;
    let mut neg = false;
    match raw.first() {
        Some(b'-') => {
            if is_unsigned {
                return Err(bad());
            }
            neg = true;
            i = 1;
        }
        Some(b'+') if lax => {
            i = 1;
        }
        _ => {}
    }
    let digits = raw.get(i..).ok_or_else(bad)?;
    if digits.is_empty() {
        return Err(bad());
    }
    let mut acc: u128 = 0;
    let mut digit_count: usize = 0;
    let mut prev_was_sep = true;
    for &b in digits {
        if b.is_ascii_digit() {
            acc = acc
                .checked_mul(10)
                .and_then(|v| v.checked_add(u128::from(b.saturating_sub(b'0'))))
                .ok_or_else(bad)?;
            digit_count = digit_count.saturating_add(1);
            prev_was_sep = false;
        } else if grouping_size > 0 && b == grouping_sep && !prev_was_sep {
            prev_was_sep = true;
        } else {
            return Err(bad());
        }
    }
    if digit_count == 0 || prev_was_sep {
        return Err(bad());
    }
    let signed_val = |v: u128| -> DFDLResult<i128> {
        if neg {
            if v == (i128::MAX as u128).saturating_add(1) {
                Ok(i128::MIN)
            } else {
                i128::try_from(v)
                    .map_err(|_| bad())
                    .and_then(|p| p.checked_neg().ok_or_else(bad))
            }
        } else {
            i128::try_from(v).map_err(|_| bad())
        }
    };
    match simple_type {
        DfdlSimpleType::Byte => i8::try_from(signed_val(acc)?)
            .map(ArenaValue::Byte)
            .map_err(|_| bad()),
        DfdlSimpleType::Short => i16::try_from(signed_val(acc)?)
            .map(ArenaValue::Short)
            .map_err(|_| bad()),
        DfdlSimpleType::Int => i32::try_from(signed_val(acc)?)
            .map(ArenaValue::Int)
            .map_err(|_| bad()),
        DfdlSimpleType::Long => i64::try_from(signed_val(acc)?)
            .map(ArenaValue::Long)
            .map_err(|_| bad()),
        DfdlSimpleType::UnsignedByte => u8::try_from(acc)
            .map(ArenaValue::UnsignedByte)
            .map_err(|_| bad()),
        DfdlSimpleType::UnsignedShort => u16::try_from(acc)
            .map(ArenaValue::UnsignedShort)
            .map_err(|_| bad()),
        DfdlSimpleType::UnsignedInt => u32::try_from(acc)
            .map(ArenaValue::UnsignedInt)
            .map_err(|_| bad()),
        DfdlSimpleType::UnsignedLong => u64::try_from(acc)
            .map(ArenaValue::UnsignedLong)
            .map_err(|_| bad()),
        _ => Err(bad()),
    }
}

/// Validates and pushes an ASCII or UTF-8 string slice into `arena`'s slab without allocating
/// on the common valid fast path.
fn push_encoded_string_to_arena(
    raw: &[u8],
    encoding: EncodingKind,
    replace_invalid: bool,
    arena: &mut InfosetArena,
) -> DFDLResult<ArenaValue> {
    if raw.is_ascii() {
        return Ok(ArenaValue::String(arena.push_bytes(raw)?));
    }
    match encoding {
        EncodingKind::Ascii => {
            let s = decode_fixed_ascii_bytes(raw, replace_invalid)?;
            Ok(ArenaValue::String(arena.push_str(&s)?))
        }
        EncodingKind::Utf8 => {
            if core::str::from_utf8(raw).is_ok() {
                Ok(ArenaValue::String(arena.push_bytes(raw)?))
            } else if replace_invalid {
                let s = String::from_utf8_lossy(raw);
                Ok(ArenaValue::String(arena.push_str(&s)?))
            } else {
                Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: Invalid UTF-8 sequence in bytecode VM",
                ))
            }
        }
        _ => Err(DFDLError::new_static(
            DFDLErrorKind::InternalInvariant,
            "Unsupported encoding in bytecode string push",
        )),
    }
}

/// Executes a compiled `LinearBytecodePlan::parse_ops` tape directly into `arena`.
///
/// Dispatches PoU-free schemas to [`run_parse_bytecode_fast`] (no rollback frame stack, no
/// per-opcode closure) and speculative `xs:choice` schemas to [`run_parse_bytecode_pou`].
#[inline]
pub(super) fn run_parse_bytecode<B: ByteSource + ?Sized>(
    runner: &mut DirectArenaParser<'_, '_, B>,
    plan: &LinearBytecodePlan,
    arena: &mut InfosetArena,
    call_general: Option<&mut CallGeneralFn<'_, B>>,
) -> DFDLResult<()> {
    if plan.has_pous {
        run_parse_bytecode_pou(runner, plan, arena, call_general)
    } else {
        run_parse_bytecode_fast(runner, plan, arena, call_general)
    }
}

/// Cold error constructor for insufficient explicit complex-element bits in `ExitComplex`.
#[cold]
#[inline(never)]
fn err_complex_insufficient_bits(
    qnames: &[dfdl_core::QName],
    qname_idx: u16,
    exp_bits: usize,
) -> DFDLError {
    let local = qnames
        .get(usize::from(qname_idx))
        .map_or("<unknown>", |q| q.local_name.as_str());
    DFDLError::new(
        DFDLErrorKind::Parse,
        &format!(
            "Parse Error: Insufficient bits in data. Needed {} bit(s) for complex element '{}'",
            exp_bits, local
        ),
    )
}

/// Cold handler for `ParseOp::ParseDelimitedScalar`, kept out of hot dispatch loops for I-cache density.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn handle_parse_delimited_scalar<B: ByteSource + ?Sized>(
    runner: &mut DirectArenaParser<'_, '_, B>,
    arena: &mut InfosetArena,
    qname_idx: u16,
    kind: BytecodeDelimScalarKind,
    stop_byte: u8,
    has_stop_byte: bool,
    stop_on_nl: bool,
    allow_eof: bool,
) -> DFDLResult<ArenaNodeId> {
    runner.arena_align_to(8)?;
    let start_bit = runner.reader.position().0;
    let avail_bytes = runner.reader.available_bits() / 8;
    if let Some(slice) = runner
        .reader
        .peek_bytes(avail_bytes)
        .filter(|s| s.len() == avail_bytes)
    {
        let mut end = slice.len();
        let mut hit_delim = false;
        for (idx, &b) in slice.iter().enumerate() {
            if (has_stop_byte && b == stop_byte) || (stop_on_nl && (b == b'\n' || b == b'\r')) {
                end = idx;
                hit_delim = true;
                break;
            }
        }
        if !hit_delim && !allow_eof {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Parse Error: Missing expected delimiter in bytecode VM",
            ));
        }
        let field_bytes = slice.get(..end).unwrap_or(&[]);
        let av = match kind {
            BytecodeDelimScalarKind::String {
                encoding,
                replace_invalid,
            } => push_encoded_string_to_arena(field_bytes, encoding, replace_invalid, arena)?,
            BytecodeDelimScalarKind::TextInt {
                simple_type,
                lax,
                grouping_size,
                grouping_sep,
                ..
            } => parse_delim_text_int(field_bytes, simple_type, lax, grouping_size, grouping_sep)?,
        };
        let bit_len = end.saturating_mul(8);
        if bit_len > 0 {
            runner.reader.skip_bits(bit_len)?;
        }
        arena.push_simple_arena_value_id(
            ArenaNameId(u32::from(qname_idx)),
            av,
            false,
            Some((start_bit, bit_len)),
        )
    } else {
        // Streaming byte-by-byte fallback for non-slice byte sources.
        let mut buf: alloc::vec::Vec<u8> = alloc::vec::Vec::new();
        let mut hit_delim = false;
        while runner.reader.available_bits() >= 8 {
            let Some(b) = runner.reader.peek_bytes(1).and_then(|s| s.first().copied()) else {
                break;
            };
            if (has_stop_byte && b == stop_byte) || (stop_on_nl && (b == b'\n' || b == b'\r')) {
                hit_delim = true;
                break;
            }
            let mut one = [0u8; 1];
            runner.reader.read_bytes(&mut one)?;
            dfdl_core::util::try_push(&mut buf, b)?;
        }
        if !hit_delim && !allow_eof {
            return Err(DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Parse Error: Missing expected delimiter in bytecode VM",
            ));
        }
        let av = match kind {
            BytecodeDelimScalarKind::String {
                encoding,
                replace_invalid,
            } => push_encoded_string_to_arena(&buf, encoding, replace_invalid, arena)?,
            BytecodeDelimScalarKind::TextInt {
                simple_type,
                lax,
                grouping_size,
                grouping_sep,
                ..
            } => parse_delim_text_int(&buf, simple_type, lax, grouping_size, grouping_sep)?,
        };
        arena.push_simple_arena_value_id(
            ArenaNameId(u32::from(qname_idx)),
            av,
            false,
            Some((start_bit, buf.len().saturating_mul(8))),
        )
    }
}

/// Cold handler for `ParseOp::EvalInputValueCalc`.
#[inline(never)]
fn handle_eval_ivc<B: ByteSource + ?Sized>(
    runner: &DirectArenaParser<'_, '_, B>,
    arena: &mut InfosetArena,
    parent_id: Option<ArenaNodeId>,
    qname_idx: u16,
    expr_id: ExprId,
    simple_type: DfdlSimpleType,
) -> DFDLResult<ArenaNodeId> {
    let val = eval_compiled_on_arena(runner.schema, expr_id, arena, parent_id, None)?;
    let av = coerce_dfdl_to_arena_scalar(&val, simple_type)?;
    arena.push_simple_arena_value_id(ArenaNameId(u32::from(qname_idx)), av, false, None)
}

/// Cold handler for `ParseOp::ParseDynLenString`.
#[inline(never)]
fn handle_parse_dyn_len_string<B: ByteSource + ?Sized>(
    runner: &mut DirectArenaParser<'_, '_, B>,
    arena: &mut InfosetArena,
    parent_id: Option<ArenaNodeId>,
    qname_idx: u16,
    length_expr_id: ExprId,
    encoding: EncodingKind,
    replace_invalid: bool,
) -> DFDLResult<ArenaNodeId> {
    runner.arena_align_to(8)?;
    let len_val = eval_compiled_on_arena(runner.schema, length_expr_id, arena, parent_id, None)?;
    let nbytes = dfdl_value_to_len_usize(&len_val)?;
    let bit_len = nbytes.saturating_mul(8);
    if runner.reader.available_bits() < bit_len {
        return Err(DFDLError::new_static(
            DFDLErrorKind::Parse,
            "Parse Error: Insufficient bytes for dynamic-length string",
        ));
    }
    let start_bit = runner.reader.position().0;
    let av = if nbytes == 0 {
        ArenaValue::String(dfdl_core::infoset::ArenaBytesSpan {
            offset: arena.bytes_len() as u32,
            len: 0,
        })
    } else if let Some(raw) = runner
        .reader
        .peek_bytes(nbytes)
        .filter(|s| s.len() == nbytes)
    {
        let av = push_encoded_string_to_arena(raw, encoding, replace_invalid, arena)?;
        runner.reader.skip_bits(bit_len)?;
        av
    } else {
        let mut buf = alloc::vec![0u8; nbytes];
        runner.reader.read_bytes(&mut buf)?;
        push_encoded_string_to_arena(&buf, encoding, replace_invalid, arena)?
    };
    arena.push_simple_arena_value_id(
        ArenaNameId(u32::from(qname_idx)),
        av,
        false,
        Some((start_bit, bit_len)),
    )
}

/// Cold handler for `ParseOp::CallGeneral`.
#[inline(never)]
fn handle_parse_call_general<B: ByteSource + ?Sized>(
    runner: &mut DirectArenaParser<'_, '_, B>,
    term_id: NodeId,
    arena: &mut InfosetArena,
    call_general: &mut Option<&mut CallGeneralFn<'_, B>>,
) -> DFDLResult<()> {
    let Some(cb) = call_general.as_deref_mut() else {
        return Err(DFDLError::new_static(
            DFDLErrorKind::InternalInvariant,
            "Bytecode parse VM encountered CallGeneral without callback",
        ));
    };
    cb(runner, term_id, arena)
}

/// Fast-path iterative VM dispatcher for PoU-free schemas with shallow vs deep stack sizing.
#[inline(never)]
fn run_parse_bytecode_fast<B: ByteSource + ?Sized>(
    runner: &mut DirectArenaParser<'_, '_, B>,
    plan: &LinearBytecodePlan,
    arena: &mut InfosetArena,
    call_general: Option<&mut CallGeneralFn<'_, B>>,
) -> DFDLResult<()> {
    if usize::from(plan.max_parse_frame_depth) <= SHALLOW_VM_FRAMES
        && usize::from(plan.max_parse_loop_depth) <= SHALLOW_VM_LOOPS
    {
        let mut frames = [EMPTY_FRAME; SHALLOW_VM_FRAMES];
        let mut loops = [EMPTY_LOOP; SHALLOW_VM_LOOPS];
        run_parse_bytecode_inner::<B, false>(
            runner,
            plan,
            arena,
            call_general,
            &mut frames,
            &mut loops,
            &mut [],
        )
    } else {
        run_parse_bytecode_fast_deep(runner, plan, arena, call_general)
    }
}

/// Cold deep-stack trampoline for PoU-free schemas exceeding shallow frame/loop budgets.
#[cold]
#[inline(never)]
fn run_parse_bytecode_fast_deep<B: ByteSource + ?Sized>(
    runner: &mut DirectArenaParser<'_, '_, B>,
    plan: &LinearBytecodePlan,
    arena: &mut InfosetArena,
    call_general: Option<&mut CallGeneralFn<'_, B>>,
) -> DFDLResult<()> {
    let mut frames = [EMPTY_FRAME; MAX_BYTECODE_VM_FRAMES];
    let mut loops = [EMPTY_LOOP; MAX_BYTECODE_VM_LOOPS];
    run_parse_bytecode_inner::<B, false>(
        runner,
        plan,
        arena,
        call_general,
        &mut frames,
        &mut loops,
        &mut [],
    )
}

/// Shared iterative VM loop parameterized by `WITH_POU`.
///
/// When `WITH_POU` is `false`, LLVM constant-folds away PoU tracking and rollback so the
/// fast path pays zero overhead and uses caller-sized `frames`/`loops` buffers.
#[inline(never)]
fn run_parse_bytecode_inner<B: ByteSource + ?Sized, const WITH_POU: bool>(
    runner: &mut DirectArenaParser<'_, '_, B>,
    plan: &LinearBytecodePlan,
    arena: &mut InfosetArena,
    mut call_general: Option<&mut CallGeneralFn<'_, B>>,
    frames: &mut [ParseComplexFrame],
    loops: &mut [ParseLoopFrame],
    pous: &mut [Option<ParsePoUFrame>],
) -> DFDLResult<()> {
    let ops = plan.parse_ops.as_ref();
    let qnames = plan.qnames.as_ref();
    let track_loc = arena.tracks_locations();

    let mut pc: usize = 0;
    let mut parent_id: Option<ArenaNodeId> = None;
    let mut last_pushed_id: Option<ArenaNodeId> = None;
    let mut fsp: usize = 0;
    let mut lsp: usize = 0;
    let mut pou_sp: usize = 0;

    while let Some(op) = ops.get(pc) {
        pc = pc.saturating_add(1);
        let step_res: DFDLResult<()> = (|| -> DFDLResult<()> {
            match *op {
                ParseOp::Halt => return Ok(()),
                ParseOp::Jump(target) => {
                    pc = target as usize;
                }
                ParseOp::PushPoU { fail_pc } => {
                    if !WITH_POU {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "PoU instruction executed in PoU-free bytecode VM",
                        ));
                    }
                    if pou_sp >= pous.len() {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::ImplementationLimit,
                            "Implementation Limit Exceeded: PoU stack overflow in bytecode parse VM",
                        ));
                    }
                    if let Some(slot) = pous.get_mut(pou_sp) {
                        *slot = Some(ParsePoUFrame {
                            arena_cp: arena.checkpoint(),
                            reader_cp: runner.reader.checkpoint(),
                            bit_limit: runner.reader.bit_limit(),
                            fsp,
                            lsp,
                            parent_id,
                            last_pushed_id,
                            nesting_depth: runner.current_nesting_depth,
                            fail_pc,
                            discriminated: false,
                        });
                    }
                    pou_sp = pou_sp.saturating_add(1);
                }
                ParseOp::PopPoU => {
                    if !WITH_POU {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "PoU instruction executed in PoU-free bytecode VM",
                        ));
                    }
                    let Some(next_sp) = pou_sp.checked_sub(1) else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Bytecode parse VM PoU stack underflow",
                        ));
                    };
                    pou_sp = next_sp;
                    if let Some(slot) = pous.get_mut(pou_sp) {
                        *slot = None;
                    }
                }
                ParseOp::FailChoice { choice_term_id } => {
                    if !WITH_POU {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "PoU instruction executed in PoU-free bytecode VM",
                        ));
                    }
                    return Err(DFDLError::new(
                        DFDLErrorKind::Parse,
                        &format!(
                            "Parse Error: All choice branches failed for choice term {}",
                            choice_term_id.0
                        ),
                    ));
                }
                ParseOp::EvalDiscriminator { expr_id } => {
                    if !WITH_POU {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "PoU instruction executed in PoU-free bytecode VM",
                        ));
                    }
                    let val = eval_compiled_on_arena(
                        runner.schema,
                        expr_id,
                        arena,
                        parent_id,
                        last_pushed_id,
                    )?;
                    let truthy = eval_xpath_ebv(&val)?;
                    if !truthy {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Parse Error: Discriminator evaluated to false",
                        ));
                    }
                    if let Some(top_idx) = pou_sp.checked_sub(1) {
                        if let Some(Some(ref mut pou)) = pous.get_mut(top_idx) {
                            pou.discriminated = true;
                        }
                    }
                }
                ParseOp::ApplyFraming {
                    align_bits,
                    skip_bits,
                    bit_order,
                } => {
                    runner.arena_apply_left_framing(usize::from(align_bits), bit_order)?;
                    if skip_bits > 0 {
                        runner.reader.skip_bits(skip_bits as usize)?;
                    }
                }
                ParseOp::ConsumeInitiator { term_id, delim_id } => {
                    let Some(term) = runner.schema.semantic_term(term_id) else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Bytecode VM missing ConsumeInitiator term",
                        ));
                    };
                    if term.framing.initiator == DelimiterKind::Static(delim_id) {
                        runner.arena_align_to(8)?;
                        runner.arena_consume_initiator(term)?;
                    }
                }
                ParseOp::EnterComplex {
                    term_id,
                    qname_idx,
                    align_bits,
                    leading_skip_bits,
                    initiator,
                    bit_order,
                    expected_bits,
                } => {
                    if fsp >= frames.len()
                        || runner.current_nesting_depth >= runner.max_nesting_depth
                    {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::ImplementationLimit,
                            "Implementation Limit Exceeded: nesting depth exceeded in bytecode parse VM",
                        ));
                    }
                    if usize::from(qname_idx) >= qnames.len() {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Bytecode VM qname_idx out of bounds",
                        ));
                    }
                    runner.arena_apply_left_framing(usize::from(align_bits), bit_order)?;
                    if leading_skip_bits > 0 {
                        runner.reader.skip_bits(leading_skip_bits as usize)?;
                    }
                    if initiator.is_some() {
                        let Some(term) = runner.schema.semantic_term(term_id) else {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::InternalInvariant,
                                "Bytecode VM missing EnterComplex term",
                            ));
                        };
                        runner.arena_align_to(8)?;
                        runner.arena_consume_initiator(term)?;
                    }
                    let start_bit = runner.reader.position().0;
                    let elem_id =
                        arena.start_element_id(ArenaNameId(u32::from(qname_idx)), false, None)?;
                    let (limit_state, prev_limit_val, frame_expected) =
                        if let Some(exp_bits_u32) = expected_bits {
                            let exp_bits = exp_bits_u32 as usize;
                            let prev = runner.reader.bit_limit();
                            let target = start_bit.saturating_add(exp_bits);
                            let new_limit = Some(match prev {
                                Some(p) => p.min(target),
                                None => target,
                            });
                            if new_limit != prev {
                                runner.reader.set_bit_limit(new_limit);
                                match prev {
                                    None => (1u8, 0usize, exp_bits_u32),
                                    Some(pv) => (2u8, pv, exp_bits_u32),
                                }
                            } else {
                                (0u8, 0usize, exp_bits_u32)
                            }
                        } else {
                            (0u8, 0usize, IMPLICIT_BITS)
                        };
                    if let Some(slot) = frames.get_mut(fsp) {
                        *slot = ParseComplexFrame {
                            start_bit,
                            prev_limit_val,
                            prev_parent: parent_id
                                .map_or(dfdl_core::infoset::ARENA_NONE, |id| id.0),
                            elem_id: elem_id.0,
                            expected_bits: frame_expected,
                            limit_state,
                            bit_order,
                        };
                    }
                    fsp = fsp.saturating_add(1);
                    parent_id = Some(elem_id);
                    runner.current_nesting_depth = runner.current_nesting_depth.saturating_add(1);
                }
                ParseOp::ExitComplex {
                    qname_idx,
                    trailing_skip_bits,
                } => {
                    let Some(next_fsp) = fsp.checked_sub(1) else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Bytecode parse VM frame stack underflow",
                        ));
                    };
                    fsp = next_fsp;
                    let Some(&frame) = frames.get(fsp) else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Bytecode parse VM missing complex frame",
                        ));
                    };
                    runner.current_nesting_depth = runner.current_nesting_depth.saturating_sub(1);
                    match frame.limit_state {
                        1 => runner.reader.set_bit_limit(None),
                        2 => runner.reader.set_bit_limit(Some(frame.prev_limit_val)),
                        _ => {}
                    }
                    if frame.expected_bits != IMPLICIT_BITS {
                        let exp_bits = frame.expected_bits as usize;
                        let cur = runner.reader.position().0;
                        let target_bit = frame.start_bit.saturating_add(exp_bits);
                        if cur < target_bit {
                            runner.ensure_bit_order(frame.bit_order)?;
                            let to_skip = target_bit.saturating_sub(cur);
                            if runner.reader.skip_bits(to_skip).is_err() {
                                return Err(err_complex_insufficient_bits(
                                    qnames, qname_idx, exp_bits,
                                ));
                            }
                        } else if cur > target_bit {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::Parse,
                                "Complex element child data exceeded explicit length",
                            ));
                        }
                    }
                    arena.end_element_id(ArenaNameId(u32::from(qname_idx)))?;
                    if track_loc {
                        let end_bit = runner.reader.position().0;
                        arena.set_node_location(
                            ArenaNodeId(frame.elem_id),
                            frame.start_bit,
                            end_bit.saturating_sub(frame.start_bit),
                        );
                    }
                    if trailing_skip_bits > 0 {
                        runner.reader.skip_bits(trailing_skip_bits as usize)?;
                    }
                    if WITH_POU { last_pushed_id = Some(ArenaNodeId(frame.elem_id)); }
                    parent_id = (frame.prev_parent != dfdl_core::infoset::ARENA_NONE)
                        .then_some(ArenaNodeId(frame.prev_parent));
                }
                ParseOp::RunFixedBinarySeq {
                    seq_term_id,
                    name_table_idx,
                } => {
                    let Some(term) = runner.schema.semantic_term(seq_term_id) else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Bytecode VM missing RunFixedBinarySeq term",
                        ));
                    };
                    let SemanticTermKind::Sequence(seq) = &term.kind else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Bytecode VM RunFixedBinarySeq expected sequence",
                        ));
                    };
                    let Some(ref fb) = seq.fixed_binary else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Bytecode VM RunFixedBinarySeq missing FixedBinarySequencePlan",
                        ));
                    };
                    let tbl = usize::from(name_table_idx);
                    let step_name_ids = plan
                        .fixed_seq_name_ids
                        .get(tbl)
                        .map(alloc::boxed::Box::as_ref);
                    let fused_ops = plan
                        .fixed_seq_fused_ops
                        .get(tbl)
                        .map(alloc::boxed::Box::as_ref);
                    let within_array_bounds = !fb.has_array_steps
                        || fb.steps.iter().all(|s| {
                            s.repeat_count <= 1
                                || runner
                                    .arena_check_array_bounds(s.repeat_count as usize)
                                    .is_ok()
                        });
                    if within_array_bounds
                        && runner
                            .reader
                            .position()
                            .0
                            .is_multiple_of(fb.required_alignment_bits)
                        && runner.arena_parse_fixed_binary_seq(
                            fb,
                            step_name_ids,
                            fused_ops,
                            arena,
                        )?
                    {
                        runner.fused_sequence_hits = runner.fused_sequence_hits.saturating_add(1);
                    } else {
                        runner.arena_parse_term(seq_term_id, arena, parent_id)?;
                    }
                }
                ParseOp::ParseSimpleElement { term_id, qname_idx } => {
                    let Some(term) = runner.schema.semantic_term(term_id) else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Bytecode VM missing ParseSimpleElement term",
                        ));
                    };
                    let SemanticTermKind::SimpleElement { codec, .. } = &term.kind else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Bytecode VM ParseSimpleElement expected simple element",
                        ));
                    };
                    if usize::from(qname_idx) >= qnames.len() {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Bytecode VM qname_idx out of bounds",
                        ));
                    }
                    runner.arena_apply_left_framing(
                        term.framing.alignment_bits,
                        term.framing.bit_order,
                    )?;
                    if matches!(
                        codec,
                        dfdl_sir::semantic::PhysicalCodecPlan::TextString { .. }
                    ) || !matches!(term.framing.initiator, DelimiterKind::None)
                    {
                        runner.arena_align_to(8)?;
                    }
                    runner.arena_consume_initiator(term)?;
                    let start_bit = runner.reader.position().0;
                    let (arena_val, bit_len) =
                        runner.arena_decode_simple_codec(term, codec, arena)?;
                    let end_bit = start_bit.saturating_add(bit_len);
                    push_arena_scalar_validation(
                        runner.schema,
                        &mut runner.validation,
                        term,
                        arena,
                        &arena_val,
                        end_bit / 8,
                    )?;
                    let nid = arena.push_simple_arena_value_id(
                        ArenaNameId(u32::from(qname_idx)),
                        arena_val,
                        false,
                        Some((start_bit, bit_len)),
                    )?;
                    if WITH_POU { last_pushed_id = Some(nid); }
                }
                ParseOp::ParseDelimitedScalar {
                    qname_idx,
                    kind,
                    stop_byte,
                    has_stop_byte,
                    stop_on_nl,
                    allow_eof,
                    ..
                } => {
                    let nid = handle_parse_delimited_scalar(
                        runner,
                        arena,
                        qname_idx,
                        kind,
                        stop_byte,
                        has_stop_byte,
                        stop_on_nl,
                        allow_eof,
                    )?;
                    if WITH_POU {
                        last_pushed_id = Some(nid);
                    }
                }
                ParseOp::ConsumeByte { byte } => {
                    if let Some(p) = runner.reader.peek_bytes(1).and_then(|s| s.first().copied()) {
                        if p != byte {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::Parse,
                                "Parse Error: Expected delimiter byte did not match",
                            ));
                        }
                        runner.reader.skip_bits(8)?;
                    } else {
                        let mut one = [0u8; 1];
                        runner.reader.read_bytes(&mut one)?;
                        if one[0] != byte {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::Parse,
                                "Parse Error: Expected delimiter byte did not match",
                            ));
                        }
                    }
                }
                ParseOp::ConsumeNl { can_be_missing } => {
                    consume_nl_helper(runner, can_be_missing)?;
                }
                ParseOp::EvalInputValueCalc {
                    qname_idx,
                    expr_id,
                    simple_type,
                    ..
                } => {
                    let nid = handle_eval_ivc(
                        runner,
                        arena,
                        parent_id,
                        qname_idx,
                        expr_id,
                        simple_type,
                    )?;
                    if WITH_POU {
                        last_pushed_id = Some(nid);
                    }
                }
                ParseOp::ParseDynLenString {
                    qname_idx,
                    length_expr_id,
                    encoding,
                    replace_invalid,
                    ..
                } => {
                    let nid = handle_parse_dyn_len_string(
                        runner,
                        arena,
                        parent_id,
                        qname_idx,
                        length_expr_id,
                        encoding,
                        replace_invalid,
                    )?;
                    if WITH_POU {
                        last_pushed_id = Some(nid);
                    }
                }
                ParseOp::ChoiceLookAhead {
                    choice_term_id,
                    table_idx,
                } => {
                    pc = dispatch_choice_lookahead(runner, plan, choice_term_id, table_idx)?;
                }
                ParseOp::LoopFixedBegin { count, end_pc } => {
                    if count == 0 {
                        pc = end_pc as usize;
                        return Ok(());
                    }
                    if lsp >= loops.len() {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::ImplementationLimit,
                            "Implementation Limit Exceeded: loop stack overflow in bytecode parse VM",
                        ));
                    }
                    runner.arena_check_array_bounds(1)?;
                    if let Some(slot) = loops.get_mut(lsp) {
                        *slot = ParseLoopFrame {
                            done: 0,
                            max_iters: count,
                            min_occurs: count,
                            is_dot_pattern: false,
                            term_id: NodeId(0),
                        };
                    }
                    lsp = lsp.saturating_add(1);
                }
                ParseOp::LoopExprBegin { term_id, end_pc } => {
                    let count_u32 = resolve_loop_expr_count(runner, term_id, arena, parent_id)?;
                    if count_u32 == 0 {
                        pc = end_pc as usize;
                        return Ok(());
                    }
                    if lsp >= loops.len() {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::ImplementationLimit,
                            "Implementation Limit Exceeded: loop stack overflow in bytecode parse VM",
                        ));
                    }
                    runner.arena_check_array_bounds(1)?;
                    if let Some(slot) = loops.get_mut(lsp) {
                        *slot = ParseLoopFrame {
                            done: 0,
                            max_iters: count_u32,
                            min_occurs: 0,
                            is_dot_pattern: false,
                            term_id,
                        };
                    }
                    lsp = lsp.saturating_add(1);
                }
                ParseOp::LoopDotPatternBegin {
                    term_id,
                    min_occurs,
                    max_occurs,
                    end_pc,
                } => {
                    let Some(term) = runner.schema.semantic_term(term_id) else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Bytecode VM missing LoopDotPatternBegin term",
                        ));
                    };
                    let max_iters = max_occurs.unwrap_or(u32::MAX);
                    if max_iters == 0 || !dot_pattern_probe(runner, term, 0, min_occurs)? {
                        pc = end_pc as usize;
                        return Ok(());
                    }
                    if lsp >= loops.len() {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::ImplementationLimit,
                            "Implementation Limit Exceeded: loop stack overflow in bytecode parse VM",
                        ));
                    }
                    runner.arena_check_array_bounds(1)?;
                    if let Some(slot) = loops.get_mut(lsp) {
                        *slot = ParseLoopFrame {
                            done: 0,
                            max_iters,
                            min_occurs,
                            is_dot_pattern: true,
                            term_id,
                        };
                    }
                    lsp = lsp.saturating_add(1);
                }
                ParseOp::LoopEnd { begin_pc } => {
                    let Some(idx) = lsp.checked_sub(1) else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Bytecode parse VM loop stack underflow",
                        ));
                    };
                    let Some(frame) = loops.get_mut(idx) else {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::InternalInvariant,
                            "Bytecode parse VM missing loop frame",
                        ));
                    };
                    frame.done = frame.done.saturating_add(1);
                    let mut keep_going = frame.done < frame.max_iters;
                    if keep_going && frame.is_dot_pattern {
                        let Some(term) = runner.schema.semantic_term(frame.term_id) else {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::InternalInvariant,
                                "Bytecode VM missing dot-pattern term",
                            ));
                        };
                        keep_going = dot_pattern_probe(runner, term, frame.done, frame.min_occurs)?;
                    }
                    if keep_going {
                        runner.arena_check_array_bounds(frame.done.saturating_add(1) as usize)?;
                        pc = (begin_pc as usize).saturating_add(1);
                    } else {
                        lsp = idx;
                    }
                }
                ParseOp::CallGeneral { term_id } => {
                    handle_parse_call_general(runner, term_id, arena, &mut call_general)?;
                }
            }
            Ok(())
        })();

        if matches!(*op, ParseOp::Halt) && step_res.is_ok() {
            return Ok(());
        }
        if let Err(err) = step_res {
            if WITH_POU && !err.is_fatal() {
                if let Some(top_idx) = pou_sp.checked_sub(1) {
                    if let Some(Some(pou)) = pous.get(top_idx).copied() {
                        if !pou.discriminated {
                            arena.rollback(pou.arena_cp);
                            runner.reader.rollback(pou.reader_cp)?;
                            runner.reader.set_bit_limit(pou.bit_limit);
                            fsp = pou.fsp;
                            lsp = pou.lsp;
                            parent_id = pou.parent_id;
                            last_pushed_id = pou.last_pushed_id;
                            runner.current_nesting_depth = pou.nesting_depth;
                            pou_sp = top_idx;
                            if let Some(slot) = pous.get_mut(top_idx) {
                                *slot = None;
                            }
                            pc = pou.fail_pc as usize;
                            continue;
                        }
                    }
                }
            }
            return Err(err);
        }
    }
    Err(DFDLError::new_static(
        DFDLErrorKind::InternalInvariant,
        "Bytecode parse VM reached end of instruction stream without Halt",
    ))
}


/// Resolves `%NL;` terminator bytes for `ParseOp::ConsumeNl`.
#[inline]
fn consume_nl_helper<B: ByteSource + ?Sized>(
    runner: &mut DirectArenaParser<'_, '_, B>,
    can_be_missing: bool,
) -> DFDLResult<()> {
    if runner.reader.available_bits() < 8 {
        if can_be_missing {
            return Ok(());
        }
        return Err(DFDLError::new_static(
            DFDLErrorKind::Parse,
            "Parse Error: Missing expected %NL; terminator at EOF",
        ));
    }
    let avail = (runner.reader.available_bits() / 8).min(2);
    let mut tmp = [0u8; 2];
    let b0_b1 = if let Some(p) = runner.reader.peek_bytes(avail) {
        (p.first().copied(), p.get(1).copied())
    } else {
        let dst = tmp.get_mut(..1).unwrap_or(&mut []);
        runner.reader.read_bytes(dst)?;
        match dst.first().copied() {
            Some(b'\n') => return Ok(()),
            Some(b'\r') => {
                if runner.reader.available_bits() >= 8 {
                    if let Some(b'\n') =
                        runner.reader.peek_bytes(1).and_then(|s| s.first().copied())
                    {
                        runner.reader.skip_bits(8)?;
                    }
                }
                return Ok(());
            }
            _ => {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: Expected %NL; terminator",
                ));
            }
        }
    };
    match b0_b1 {
        (Some(b'\r'), Some(b'\n')) => runner.reader.skip_bits(16),
        (Some(b'\n'), _) | (Some(b'\r'), _) => runner.reader.skip_bits(8),
        _ => Err(DFDLError::new_static(
            DFDLErrorKind::Parse,
            "Parse Error: Expected %NL; terminator",
        )),
    }
}

/// Evaluates `dfdlx:lookAhead` choice dispatch with a 1-byte `peek_bytes` fast path.
#[inline]
fn dispatch_choice_lookahead<B: ByteSource + ?Sized>(
    runner: &mut DirectArenaParser<'_, '_, B>,
    plan: &LinearBytecodePlan,
    _choice_term_id: NodeId,
    table_idx: u16,
) -> DFDLResult<usize> {
    let Some(tbl) = plan.lookahead_tables.get(usize::from(table_idx)) else {
        return Err(DFDLError::new_static(
            DFDLErrorKind::InternalInvariant,
            "Bytecode VM ChoiceLookAhead table out of bounds",
        ));
    };
    let Some(spec) = tbl.spec.as_ref() else {
        return Err(DFDLError::new_static(
            DFDLErrorKind::InternalInvariant,
            "Bytecode VM ChoiceLookAhead missing self-contained spec",
        ));
    };
    let la = &spec.lookahead;
    let key_ranges = spec.key_ranges.as_ref();
    if runner.reader.bit_order() != la.bit_order {
        runner.ensure_bit_order(la.bit_order)?;
    }
    if !la.cast_to_string && !runner.allow_expression_result_coercion {
        super::element::validate_expression_result_coercion(
            &DfdlValue::UnsignedLong(0),
            &DfdlSimpleType::String,
        )?;
    }
    // Fast 1-byte peek path for byte-aligned 8-bit `dfdlx:lookAhead(0, 8)` keys (e.g., FakeTDL).
    let raw_u64 = if la.offset_bits == 0 && la.bit_count == 8 && runner.reader.is_byte_aligned() {
        if let Some(b) = runner.reader.peek_bytes(1).and_then(|s| s.first().copied()) {
            u64::from(b)
        } else {
            let raw_val = runner.reader.lookahead_bits(0, 8)?;
            u64::try_from(raw_val).map_err(|_| {
                DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: Choice dispatch lookahead exceeded 64 bits",
                )
            })?
        }
    } else {
        let raw_val = runner
            .reader
            .lookahead_bits(la.offset_bits, usize::from(la.bit_count))?;
        u64::try_from(raw_val).map_err(|_| {
            DFDLError::new_static(
                DFDLErrorKind::Parse,
                "Parse Error: Choice dispatch lookahead exceeded 64 bits",
            )
        })?
    };
    let Some(branch_id) = la.lookup_u64(raw_u64, key_ranges) else {
        return Err(DFDLError::new(
            DFDLErrorKind::Parse,
            &format!(
                "Parse Error: Choice dispatch key '{}' did not match any branch",
                raw_u64
            ),
        ));
    };
    let Some(entry) = tbl.entries.iter().find(|e| e.branch_id == branch_id) else {
        return Err(DFDLError::new_static(
            DFDLErrorKind::InternalInvariant,
            "Bytecode VM ChoiceLookAhead target missing",
        ));
    };
    Ok(entry.target_pc as usize)
}

/// Evaluates `occursCount` and records validation diagnostics for `ParseOp::LoopExprBegin`.
#[inline(never)]
fn resolve_loop_expr_count<B: ByteSource + ?Sized>(
    runner: &mut DirectArenaParser<'_, '_, B>,
    term_id: NodeId,
    arena: &InfosetArena,
    parent_id: Option<ArenaNodeId>,
) -> DFDLResult<u32> {
    let Some(term) = runner.schema.semantic_term(term_id) else {
        return Err(DFDLError::new_static(
            DFDLErrorKind::InternalInvariant,
            "Bytecode VM missing LoopExprBegin term",
        ));
    };
    let occ = match &term.kind {
        SemanticTermKind::SimpleElement { occurrence, .. }
        | SemanticTermKind::ComplexElement { occurrence, .. } => occurrence,
        _ => {
            return Err(DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Bytecode VM LoopExprBegin expected element",
            ));
        }
    };
    let count = runner.arena_resolve_occurs_count(term, occ, arena, parent_id)?;
    if let Some(ref mut val_state) = runner.validation {
        if occ.occurs_count_kind == OccursCountKind::Expression
            && (count < occ.min_occurs || occ.max_occurs.is_some_and(|m| count > m))
        {
            let msg = match occ.max_occurs {
                Some(max) => format!(
                    "Validation Error: Invalid content: element '{}' occurs {} times, expected between '{}' and '{}'",
                    term.name.local_name, count, occ.min_occurs, max
                ),
                None => format!(
                    "Validation Error: Invalid content: element '{}' occurs {} times, less than minOccurs {}",
                    term.name.local_name, count, occ.min_occurs
                ),
            };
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
    Ok(u32::try_from(count).unwrap_or(u32::MAX))
}

/// Full speculative VM loop supporting `PushPoU` / `EvalDiscriminator` / `PopPoU` rollback.
#[cold]
#[inline(never)]
fn run_parse_bytecode_pou<B: ByteSource + ?Sized>(
    runner: &mut DirectArenaParser<'_, '_, B>,
    plan: &LinearBytecodePlan,
    arena: &mut InfosetArena,
    call_general: Option<&mut CallGeneralFn<'_, B>>,
) -> DFDLResult<()> {
    let mut frames = [EMPTY_FRAME; MAX_BYTECODE_VM_FRAMES];
    let mut loops = [EMPTY_LOOP; MAX_BYTECODE_VM_LOOPS];
    const EMPTY_POU: Option<ParsePoUFrame> = None;
    let mut pous = [EMPTY_POU; MAX_BYTECODE_VM_POUS];
    run_parse_bytecode_inner::<B, true>(
        runner,
        plan,
        arena,
        call_general,
        &mut frames,
        &mut loops,
        &mut pous,
    )
}

/// Evaluates `testPattern="."` for a complex array iteration while preserving `min_occurs`.
fn dot_pattern_probe<B: ByteSource + ?Sized>(
    runner: &mut DirectArenaParser<'_, '_, B>,
    term: &SemanticTerm,
    parsed_count: u32,
    min_occurs: u32,
) -> DFDLResult<bool> {
    match runner.arena_dot_pattern_matches(term) {
        Ok(true) => Ok(true),
        Ok(false) => {
            if parsed_count < min_occurs {
                return Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &format!(
                        "Parse Error: Discriminator pattern '.' failed at EOF or line terminator for element '{}'",
                        term.name.local_name
                    ),
                ));
            }
            Ok(false)
        }
        Err(e) if e.is_fatal() => Err(e),
        Err(e) => {
            if parsed_count < min_occurs {
                return Err(e);
            }
            Ok(false)
        }
    }
}
