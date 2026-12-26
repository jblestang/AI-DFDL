//! Compact 16-byte linear bytecode VM for `dfdl-validator` (`#![no_std]`, `#![forbid(unsafe_code)]`).
//!
//! Lowers a compiled [`ValidatorPlan`] into a contiguous tape of 16-byte
//! [`ValidatorBytecodeOp`] instructions with flat side-tables so fixed-layout binary
//! validation avoids enum-size bloat, per-field `read_bits_u64` dispatch, `i128` promotion,
//! and heap indirection on hot ASCII/enum/boolean/integer checks.
//!
//! # Fast-Path Elisions
//!
//! When `exact_wire_bits == Some(bits)` is byte-aligned and choice-free:
//! - Upfront `input.len() >= exact_bytes` guarantees every in-range op is in bounds (short
//!   inputs fall back coldly to `exec_ops` so `ProcessingFailure` still reports the exact
//!   first truncated field and bit offset).
//! - All `ValidatorOp::SkipCheckedBits` ops and unconstrained/unretained IEEE-754
//!   `Float32`/`Float64` `CheckScalar` ops are elided completely.
//! - Fixed-layout schemas with range/enum/fixed facets lower into a compact stream of
//!   16-byte instructions (8 ops per 128 B cache line).

extern crate alloc;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;

use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::kernel::state::CompactScalar;
use dfdl_sir::semantic::ValidationCheckKind;
use dfdl_sir::types::{BinaryBooleanRep, NodeId};

use super::engine::{
    exec_ops, write_retained_slot, ProcessingFailure, ProcessingFailureKind, ValidatorConfig,
    ValidatorRuntime,
};
use super::plan::{ScalarCheckOp, ScalarConst, ScalarRange, ValidatorOp, ValidatorPlan, WireKind};

/// Compact opcode discriminant stored in [`ValidatorBytecodeOp::op`].
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VmOp {
    /// Byte-aligned `u8` with `xs:element/@fixed` (`payload & 0xFF` = expected byte).
    CheckU8Fixed = 0,
    /// Byte-aligned 1/2/4/8-byte integer with `fixed` (`const_i64[payload]`).
    CheckIntFixed = 1,
    /// Byte-aligned 1/2/4/8-byte integer with range (`ranges_i64[payload]`).
    CheckIntRange = 2,
    /// Byte-aligned integer checked against normative `dfdlx:repValues` (`int_lists`).
    CheckIntRepValues = 3,
    /// Byte-aligned integer checked against XSD `xs:enumeration` (`int_lists`).
    CheckIntEnum = 4,
    /// Byte-aligned 1-byte binary boolean (`true_rep`, `false_rep`, flags, optional fixed).
    CheckBoolU8 = 5,
    /// Byte-aligned strict 7-bit US-ASCII span (`arg_u16` = byte length).
    CheckAscii = 6,
    /// 1-byte ASCII string with 1..=4 single-byte enum values stored inline in `payload`.
    CheckAsciiU8Enum4 = 7,
    /// Byte-aligned `xs:hexBinary` with `fixed` slice (`byte_slices[payload]`).
    CheckBytesFixed = 8,
    /// Byte-aligned `US-ASCII` string with `fixed` slice (`byte_slices[payload]`).
    CheckAsciiFixed = 9,
    /// Byte-aligned IEEE-754 `f32`/`f64` with range (`ranges_f64[payload]`).
    CheckFloatRange = 10,
    /// Byte-aligned integer stored into a `ValueSlotId` (`payload` = slot id).
    RetainSlotInt = 11,
    /// Aligned fixed-count scalar array (`array_specs[byte_off]`).
    FixedArrayCheck = 12,
    /// Exact-match delegate to `exec_ops` for a single `plan.ops()[byte_off]`.
    FallbackOp = 13,
    /// Terminates execution cleanly.
    Halt = 14,
}

// Width/endian/signedness flag bits packed into `ValidatorBytecodeOp::aux`.
const INT_WIDTH_1: u8 = 0;
const INT_WIDTH_2: u8 = 1;
const INT_WIDTH_4: u8 = 2;
const INT_WIDTH_8: u8 = 3;
const INT_WIDTH_MASK: u8 = 0x03;
const INT_BIG_ENDIAN: u8 = 1 << 2;
const INT_SIGNED: u8 = 1 << 3;
const INT_UNCONSTRAINED_ERROR_ASCII: u8 = 1 << 4;

// Flag bits packed into `CheckBoolU8` payload byte 2.
const BOOL_HAS_TRUE_REP: u8 = 1 << 0;
const BOOL_HAS_FALSE_REP: u8 = 1 << 1;
const BOOL_HAS_FIXED: u8 = 1 << 2;
const BOOL_FIXED_VAL: u8 = 1 << 3;

/// Fixed-width 16-byte validation VM instruction (`8` ops per 128 B cache line).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ValidatorBytecodeOp {
    /// Opcode tag (`VmOp as u8`).
    pub op: u8,
    /// Width/endian/signedness flags or inline ASCII enum count.
    pub aux: u8,
    /// Secondary operand (`byte_len` for ASCII, flags, etc.).
    pub arg_u16: u16,
    /// 0-based byte offset in `input`, or table/op index for `FixedArrayCheck`/`FallbackOp`.
    pub byte_off: u32,
    /// Owning schema `NodeId.0`.
    pub term_id: u32,
    /// Opcode-specific 32-bit immediate payload.
    pub payload: u32,
}

const _: () = assert!(core::mem::size_of::<ValidatorBytecodeOp>() == 16);

/// Compact `i64` range descriptor avoiding `i128` comparisons on standard binary integers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CompactI64Range {
    /// Active inclusive lower bound (`has_flags & 1`).
    pub min_inc: i64,
    /// Active inclusive upper bound (`has_flags & 2`).
    pub max_inc: i64,
    /// Active exclusive lower bound (`has_flags & 4`).
    pub min_exc: i64,
    /// Active exclusive upper bound (`has_flags & 8`).
    pub max_exc: i64,
    /// Bitmask of active bounds (`0..=15`).
    pub has_flags: u8,
}

impl CompactI64Range {
    /// Attempts to lower a `ScalarRange` into `i64` bounds.
    fn from_scalar_range(r: ScalarRange) -> Option<Self> {
        let mut out = Self {
            min_inc: 0,
            max_inc: 0,
            min_exc: 0,
            max_exc: 0,
            has_flags: 0,
        };
        if let Some(v) = r.min_i128_inc {
            out.min_inc = i64::try_from(v).ok()?;
            out.has_flags |= 1;
        }
        if let Some(v) = r.max_i128_inc {
            out.max_inc = i64::try_from(v).ok()?;
            out.has_flags |= 2;
        }
        if let Some(v) = r.min_i128_exc {
            out.min_exc = i64::try_from(v).ok()?;
            out.has_flags |= 4;
        }
        if let Some(v) = r.max_i128_exc {
            out.max_exc = i64::try_from(v).ok()?;
            out.has_flags |= 8;
        }
        Some(out)
    }

    /// Evaluates active bounds against `val`.
    #[inline]
    const fn matches(self, val: i64) -> bool {
        if (self.has_flags & 1) != 0 && val < self.min_inc {
            return false;
        }
        if (self.has_flags & 2) != 0 && val > self.max_inc {
            return false;
        }
        if (self.has_flags & 4) != 0 && val <= self.min_exc {
            return false;
        }
        if (self.has_flags & 8) != 0 && val >= self.max_exc {
            return false;
        }
        true
    }
}

/// Compact fixed-count byte-aligned array loop descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BytecodeArraySpec {
    /// Start byte offset in `input`.
    pub start_byte: u32,
    /// Stride in bytes between consecutive occurrences.
    pub stride_bytes: u32,
    /// Exact occurrence count (`>= 2`).
    pub count: u32,
    /// Pre-lowered per-element check instruction (with `byte_off == 0`).
    pub elem_op: ValidatorBytecodeOp,
}

/// Flat bytecode program paired with side-tables lowered once from [`ValidatorPlan`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ValidatorBytecode {
    /// Linear 16-byte instruction tape ending with `VmOp::Halt`.
    pub ops: Box<[ValidatorBytecodeOp]>,
    /// Exact fixed byte length when choice-free and byte-aligned (`SkipCheckedBits` elided).
    pub exact_bytes: Option<usize>,
    /// Flat integer constant pool.
    pub const_i64: Box<[i64]>,
    /// Flat `i64` range pool.
    pub ranges_i64: Box<[CompactI64Range]>,
    /// Flat `f64` range pool.
    pub ranges_f64: Box<[ScalarRange]>,
    /// Flat integer list pool for `repValues` and `xs:enumeration`.
    pub int_lists: Box<[i64]>,
    /// Flat raw byte pool for `fixed` `hexBinary` / `US-ASCII` checks.
    pub const_bytes: Box<[u8]>,
    /// `(offset, len)` descriptors into `const_bytes`.
    pub byte_slices: Box<[(u32, u32)]>,
    /// Aligned fixed-array descriptors.
    pub array_specs: Box<[BytecodeArraySpec]>,
    /// `true` when every op in `ops` runs directly in the bytecode VM without `FallbackOp`.
    pub all_native: bool,
}

/// Builder collecting flat side-tables while lowering `ValidatorOp` instructions.
struct BcBuilder {
    ops: Vec<ValidatorBytecodeOp>,
    const_i64: Vec<i64>,
    ranges_i64: Vec<CompactI64Range>,
    ranges_f64: Vec<ScalarRange>,
    int_lists: Vec<i64>,
    const_bytes: Vec<u8>,
    byte_slices: Vec<(u32, u32)>,
    array_specs: Vec<BytecodeArraySpec>,
    all_native: bool,
}

impl BcBuilder {
    fn new() -> Self {
        Self {
            ops: Vec::new(),
            const_i64: Vec::new(),
            ranges_i64: Vec::new(),
            ranges_f64: Vec::new(),
            int_lists: Vec::new(),
            const_bytes: Vec::new(),
            byte_slices: Vec::new(),
            array_specs: Vec::new(),
            all_native: true,
        }
    }

    fn push_int_const(&mut self, v: i64) -> Option<u32> {
        let idx = u32::try_from(self.const_i64.len()).ok()?;
        self.const_i64.push(v);
        Some(idx)
    }

    fn push_int_list(&mut self, vals: &[ScalarConst]) -> Option<u32> {
        let off = u16::try_from(self.int_lists.len()).ok()?;
        let len = u16::try_from(vals.len()).ok()?;
        for sc in vals {
            let ScalarConst::Int(v) = *sc else {
                return None;
            };
            self.int_lists.push(i64::try_from(v).ok()?);
        }
        Some(u32::from(off) | (u32::from(len) << 16))
    }

    fn push_raw_int_list(&mut self, vals: &[i128]) -> Option<u32> {
        let off = u16::try_from(self.int_lists.len()).ok()?;
        let len = u16::try_from(vals.len()).ok()?;
        for &v in vals {
            self.int_lists.push(i64::try_from(v).ok()?);
        }
        Some(u32::from(off) | (u32::from(len) << 16))
    }

    fn push_bytes(&mut self, data: &[u8]) -> Option<u32> {
        let off = u32::try_from(self.const_bytes.len()).ok()?;
        let len = u32::try_from(data.len()).ok()?;
        let idx = u32::try_from(self.byte_slices.len()).ok()?;
        self.const_bytes.extend_from_slice(data);
        self.byte_slices.push((off, len));
        Some(idx)
    }

    /// Packs `(width_code, byte_order, signed)` for aligned 1/2/4/8-byte integers.
    fn int_aux(bit_len: usize, byte_order: ByteOrder, signed: bool) -> Option<u8> {
        let w = match bit_len {
            8 => INT_WIDTH_1,
            16 => INT_WIDTH_2,
            32 => INT_WIDTH_4,
            64 => INT_WIDTH_8,
            _ => return None,
        };
        let mut aux = w;
        if byte_order == ByteOrder::BigEndian {
            aux |= INT_BIG_ENDIAN;
        }
        if signed {
            aux |= INT_SIGNED;
        }
        Some(aux)
    }

    /// Attempts to lower one byte-aligned [`ScalarCheckOp`] into 0 or more compact instructions.
    fn lower_scalar(
        &mut self,
        sc: &ScalarCheckOp,
        base_byte: usize,
        elide_noop_float: bool,
    ) -> Option<Vec<ValidatorBytecodeOp>> {
        if sc.bit_order != BitOrder::MostSignificantBitFirst || !sc.bit_offset.is_multiple_of(8) {
            return None;
        }
        let byte_off = u32::try_from(base_byte.checked_add(sc.bit_offset / 8)?).ok()?;
        let term_id = sc.term_id.0;
        let mut emitted = Vec::new();

        match sc.wire_kind {
            WireKind::Int { signed } => {
                // Keep unsigned 64-bit constrained values on exact `i128` `exec_ops` fallback
                // so values above `i64::MAX` are never truncated to negative `i64`.
                if sc.bit_length == 64
                    && !signed
                    && (sc.fixed.is_some()
                        || sc.enumeration.is_some()
                        || sc.range.is_some()
                        || sc.rep_values.is_some())
                {
                    return None;
                }
                let aux = Self::int_aux(sc.bit_length, sc.byte_order, signed)?;
                if let Some(slot) = sc.retain_slot {
                    let slot_u32 = slot.0;
                    emitted.push(ValidatorBytecodeOp {
                        op: VmOp::RetainSlotInt as u8,
                        aux,
                        arg_u16: 0,
                        byte_off,
                        term_id,
                        payload: slot_u32,
                    });
                }
                if let Some(ref reps) = sc.rep_values {
                    let packed = self.push_raw_int_list(reps)?;
                    emitted.push(ValidatorBytecodeOp {
                        op: VmOp::CheckIntRepValues as u8,
                        aux,
                        arg_u16: 0,
                        byte_off,
                        term_id,
                        payload: packed,
                    });
                }
                if let Some(ScalarConst::Int(exp)) = sc.fixed {
                    if sc.bit_length == 8 && !signed && (0..=255).contains(&exp) {
                        emitted.push(ValidatorBytecodeOp {
                            op: VmOp::CheckU8Fixed as u8,
                            aux: 0,
                            arg_u16: 0,
                            byte_off,
                            term_id,
                            payload: exp as u32,
                        });
                    } else {
                        let cidx = self.push_int_const(i64::try_from(exp).ok()?)?;
                        emitted.push(ValidatorBytecodeOp {
                            op: VmOp::CheckIntFixed as u8,
                            aux,
                            arg_u16: 0,
                            byte_off,
                            term_id,
                            payload: cidx,
                        });
                    }
                }
                if let Some(ref enums) = sc.enumeration {
                    let packed = self.push_int_list(enums)?;
                    emitted.push(ValidatorBytecodeOp {
                        op: VmOp::CheckIntEnum as u8,
                        aux,
                        arg_u16: 0,
                        byte_off,
                        term_id,
                        payload: packed,
                    });
                }
                if let Some(range) = sc.range {
                    // Skip i64 lowering if unsigned 64-bit value could exceed i64::MAX.
                    if sc.bit_length == 64 && !signed {
                        return None;
                    }
                    let cr = CompactI64Range::from_scalar_range(range)?;
                    let ridx = u32::try_from(self.ranges_i64.len()).ok()?;
                    self.ranges_i64.push(cr);
                    emitted.push(ValidatorBytecodeOp {
                        op: VmOp::CheckIntRange as u8,
                        aux,
                        arg_u16: 0,
                        byte_off,
                        term_id,
                        payload: ridx,
                    });
                }
                Some(emitted)
            }
            WireKind::Float32 | WireKind::Float64 => {
                if sc.retain_slot.is_some() || sc.fixed.is_some() || sc.enumeration.is_some() {
                    return None;
                }
                if let Some(range) = sc.range {
                    let is_f64 = matches!(sc.wire_kind, WireKind::Float64);
                    let mut aux = if is_f64 { INT_WIDTH_8 } else { INT_WIDTH_4 };
                    if sc.byte_order == ByteOrder::BigEndian {
                        aux |= INT_BIG_ENDIAN;
                    }
                    let ridx = u32::try_from(self.ranges_f64.len()).ok()?;
                    self.ranges_f64.push(range);
                    emitted.push(ValidatorBytecodeOp {
                        op: VmOp::CheckFloatRange as u8,
                        aux,
                        arg_u16: 0,
                        byte_off,
                        term_id,
                        payload: ridx,
                    });
                    Some(emitted)
                } else if elide_noop_float {
                    // Unconstrained, unretained IEEE-754 float accepts every bit pattern.
                    Some(emitted)
                } else {
                    None
                }
            }
            WireKind::Bool {
                true_rep,
                false_rep,
            } => {
                if sc.bit_length != 8 || sc.retain_slot.is_some() || sc.enumeration.is_some() {
                    return None;
                }
                let mut flags = 0u8;
                let mut t_b = 0u8;
                let mut f_b = 0u8;
                match true_rep {
                    BinaryBooleanRep::Value(v) => {
                        t_b = u8::try_from(v).ok()?;
                        flags |= BOOL_HAS_TRUE_REP;
                    }
                    BinaryBooleanRep::Empty | BinaryBooleanRep::NotSpecified => {}
                }
                match false_rep {
                    BinaryBooleanRep::Value(v) => {
                        f_b = u8::try_from(v).ok()?;
                        flags |= BOOL_HAS_FALSE_REP;
                    }
                    BinaryBooleanRep::Empty | BinaryBooleanRep::NotSpecified => {}
                }
                if let Some(ScalarConst::Bool(exp)) = sc.fixed {
                    flags |= BOOL_HAS_FIXED;
                    if exp {
                        flags |= BOOL_FIXED_VAL;
                    }
                }
                let payload = u32::from(t_b) | (u32::from(f_b) << 8) | (u32::from(flags) << 16);
                emitted.push(ValidatorBytecodeOp {
                    op: VmOp::CheckBoolU8 as u8,
                    aux: 0,
                    arg_u16: 0,
                    byte_off,
                    term_id,
                    payload,
                });
                Some(emitted)
            }
            WireKind::HexBinary => {
                if sc.retain_slot.is_some()
                    || sc.enumeration.is_some()
                    || !sc.bit_length.is_multiple_of(8)
                {
                    return None;
                }
                if let Some(ScalarConst::Bytes(ref exp)) = sc.fixed {
                    let sidx = self.push_bytes(exp)?;
                    emitted.push(ValidatorBytecodeOp {
                        op: VmOp::CheckBytesFixed as u8,
                        aux: 0,
                        arg_u16: u16::try_from(sc.bit_length / 8).ok()?,
                        byte_off,
                        term_id,
                        payload: sidx,
                    });
                }
                Some(emitted)
            }
            WireKind::AsciiString => {
                if sc.retain_slot.is_some() || !sc.bit_length.is_multiple_of(8) {
                    return None;
                }
                let blen = u16::try_from(sc.bit_length / 8).ok()?;
                // Inline 1-byte ASCII string with 1..=4 single-byte enum values (zero side-table load!).
                if blen == 1 && sc.fixed.is_none() {
                    if let Some(ref enums) = sc.enumeration {
                        if !enums.is_empty() && enums.len() <= 4 {
                            let mut vals = [0u8; 4];
                            let mut ok = true;
                            for (i, e) in enums.iter().enumerate() {
                                if let ScalarConst::Text(ref bytes) = e {
                                    if bytes.len() == 1 && bytes.first().is_some_and(u8::is_ascii) {
                                        if let Some(slot) = vals.get_mut(i) {
                                            *slot = bytes.first().copied().unwrap_or(0);
                                        }
                                        continue;
                                    }
                                }
                                ok = false;
                                break;
                            }
                            if ok {
                                let aux = (enums.len() as u8)
                                    | if sc.error_on_non_ascii {
                                        INT_UNCONSTRAINED_ERROR_ASCII
                                    } else {
                                        0
                                    };
                                emitted.push(ValidatorBytecodeOp {
                                    op: VmOp::CheckAsciiU8Enum4 as u8,
                                    aux,
                                    arg_u16: 1,
                                    byte_off,
                                    term_id,
                                    payload: u32::from_le_bytes(vals),
                                });
                                return Some(emitted);
                            }
                        }
                    }
                }
                if sc.error_on_non_ascii {
                    emitted.push(ValidatorBytecodeOp {
                        op: VmOp::CheckAscii as u8,
                        aux: 0,
                        arg_u16: blen,
                        byte_off,
                        term_id,
                        payload: 0,
                    });
                }
                if let Some(ScalarConst::Text(ref exp)) = sc.fixed {
                    let sidx = self.push_bytes(exp)?;
                    emitted.push(ValidatorBytecodeOp {
                        op: VmOp::CheckAsciiFixed as u8,
                        aux: 0,
                        arg_u16: blen,
                        byte_off,
                        term_id,
                        payload: sidx,
                    });
                }
                if sc.enumeration.is_some() {
                    // Multi-byte or >4-value ASCII enumerations fall back to `exec_ops`.
                    return None;
                }
                Some(emitted)
            }
        }
    }
}

impl ValidatorBytecode {
    /// Compiles a flat bytecode program from `plan`'s top-level `ValidatorOp` slice.
    pub(crate) fn compile(ops: &[ValidatorOp], exact_wire_bits: Option<usize>) -> Self {
        let has_choice = ops
            .iter()
            .any(|op| matches!(op, ValidatorOp::TaggedChoice { .. }));
        let exact_bytes = match (exact_wire_bits, has_choice) {
            (Some(bits), false) if bits.is_multiple_of(8) => Some(bits / 8),
            _ => None,
        };
        let mut b = BcBuilder::new();
        // Fast path is active only for choice-free exact-byte-length plans.
        let elide_skips = exact_bytes.is_some();

        for (idx, op) in ops.iter().enumerate() {
            match op {
                ValidatorOp::SkipCheckedBits { .. } if elide_skips => {
                    // Bounds already verified upfront against `exact_bytes`.
                }
                ValidatorOp::CheckScalar(sc) if elide_skips => {
                    if let Some(lowered) = b.lower_scalar(sc, 0, true) {
                        b.ops.extend(lowered);
                    } else {
                        b.all_native = false;
                        b.ops.push(ValidatorBytecodeOp {
                            op: VmOp::FallbackOp as u8,
                            aux: 0,
                            arg_u16: 0,
                            byte_off: idx as u32,
                            term_id: sc.term_id.0,
                            payload: 0,
                        });
                    }
                }
                ValidatorOp::FixedArrayLoop {
                    term_id,
                    count,
                    start_bit_offset,
                    elem_bit_stride,
                    elem_op,
                } if elide_skips
                    && start_bit_offset.is_multiple_of(8)
                    && elem_bit_stride.is_multiple_of(8) =>
                {
                    let lowered = b.lower_scalar(elem_op, 0, true);
                    if let Some(mut list) = lowered {
                        if list.len() == 1 {
                            if let (Some(elem), Ok(sb), Ok(st), Ok(cnt)) = (
                                list.pop(),
                                u32::try_from(*start_bit_offset / 8),
                                u32::try_from(*elem_bit_stride / 8),
                                u32::try_from(*count),
                            ) {
                                let spec_idx = b.array_specs.len() as u32;
                                b.array_specs.push(BytecodeArraySpec {
                                    start_byte: sb,
                                    stride_bytes: st,
                                    count: cnt,
                                    elem_op: elem,
                                });
                                b.ops.push(ValidatorBytecodeOp {
                                    op: VmOp::FixedArrayCheck as u8,
                                    aux: 0,
                                    arg_u16: 0,
                                    byte_off: spec_idx,
                                    term_id: term_id.0,
                                    payload: 0,
                                });
                                continue;
                            }
                        }
                    }
                    b.all_native = false;
                    b.ops.push(ValidatorBytecodeOp {
                        op: VmOp::FallbackOp as u8,
                        aux: 0,
                        arg_u16: 0,
                        byte_off: idx as u32,
                        term_id: term_id.0,
                        payload: 0,
                    });
                }
                _ => {
                    b.all_native = false;
                    let tid = match op {
                        ValidatorOp::SkipCheckedBits { term_id, .. }
                        | ValidatorOp::CheckScalar(ScalarCheckOp { term_id, .. })
                        | ValidatorOp::FixedArrayLoop { term_id, .. } => term_id.0,
                        ValidatorOp::TaggedChoice { choice_term_id, .. } => choice_term_id.0,
                    };
                    b.ops.push(ValidatorBytecodeOp {
                        op: VmOp::FallbackOp as u8,
                        aux: 0,
                        arg_u16: 0,
                        byte_off: idx as u32,
                        term_id: tid,
                        payload: 0,
                    });
                }
            }
        }
        b.ops.push(ValidatorBytecodeOp {
            op: VmOp::Halt as u8,
            aux: 0,
            arg_u16: 0,
            byte_off: 0,
            term_id: 0,
            payload: 0,
        });
        Self {
            ops: b.ops.into_boxed_slice(),
            exact_bytes,
            const_i64: b.const_i64.into_boxed_slice(),
            ranges_i64: b.ranges_i64.into_boxed_slice(),
            ranges_f64: b.ranges_f64.into_boxed_slice(),
            int_lists: b.int_lists.into_boxed_slice(),
            const_bytes: b.const_bytes.into_boxed_slice(),
            byte_slices: b.byte_slices.into_boxed_slice(),
            array_specs: b.array_specs.into_boxed_slice(),
            all_native: b.all_native,
        }
    }
}

/// Reads an aligned 1/2/4/8-byte integer from `input[off..]` into `(signed_i64, raw_u64)`.
#[inline(always)]
fn read_aligned_int(input: &[u8], off: usize, aux: u8) -> (i64, u64) {
    let bo = if (aux & INT_BIG_ENDIAN) != 0 {
        ByteOrder::BigEndian
    } else {
        ByteOrder::LittleEndian
    };
    let signed = (aux & INT_SIGNED) != 0;
    let width = match aux & INT_WIDTH_MASK {
        INT_WIDTH_1 => 1usize,
        INT_WIDTH_2 => 2usize,
        INT_WIDTH_4 => 4usize,
        _ => 8usize,
    };
    let raw = input
        .get(off..off.saturating_add(width))
        .and_then(|s| dfdl_core::util::decode_aligned_raw_u64(s, bo))
        .unwrap_or(0);
    let sv = if signed {
        match width {
            1 => i64::from(raw as u8 as i8),
            2 => i64::from(raw as u16 as i16),
            4 => i64::from(raw as u32 as i32),
            _ => raw as i64,
        }
    } else {
        raw as i64
    };
    (sv, raw)
}

/// Fast strict 7-bit ASCII validation avoiding slice overhead for short fields (`<= 8` bytes).
#[inline(always)]
fn is_ascii_fast(input: &[u8], off: usize, len: usize) -> bool {
    let Some(slice) = input.get(off..off.saturating_add(len)) else {
        return false;
    };
    if len <= 8 {
        let mut acc = 0u8;
        for &b in slice {
            acc |= b;
        }
        (acc & 0x80) == 0
    } else {
        slice.is_ascii()
    }
}

// Constant opcode tags enabling direct jump-table / literal matching in `exec_single_bc_op`.
const OP_CHECK_U8_FIXED: u8 = VmOp::CheckU8Fixed as u8;
const OP_CHECK_INT_FIXED: u8 = VmOp::CheckIntFixed as u8;
const OP_CHECK_INT_RANGE: u8 = VmOp::CheckIntRange as u8;
const OP_CHECK_INT_REP_VALUES: u8 = VmOp::CheckIntRepValues as u8;
const OP_CHECK_INT_ENUM: u8 = VmOp::CheckIntEnum as u8;
const OP_CHECK_BOOL_U8: u8 = VmOp::CheckBoolU8 as u8;
const OP_CHECK_ASCII: u8 = VmOp::CheckAscii as u8;
const OP_CHECK_ASCII_U8_ENUM4: u8 = VmOp::CheckAsciiU8Enum4 as u8;
const OP_CHECK_BYTES_FIXED: u8 = VmOp::CheckBytesFixed as u8;
const OP_CHECK_ASCII_FIXED: u8 = VmOp::CheckAsciiFixed as u8;
const OP_CHECK_FLOAT_RANGE: u8 = VmOp::CheckFloatRange as u8;
const OP_RETAIN_SLOT_INT: u8 = VmOp::RetainSlotInt as u8;
const OP_FIXED_ARRAY_CHECK: u8 = VmOp::FixedArrayCheck as u8;
const OP_FALLBACK_OP: u8 = VmOp::FallbackOp as u8;
const OP_HALT: u8 = VmOp::Halt as u8;

/// Executes a single compact [`ValidatorBytecodeOp`] against pre-bounds-checked `input`.
///
/// Returns `Ok(true)` to continue execution or `Ok(false)` when [`OP_HALT`] is reached.
#[inline(always)]
fn exec_single_bc_op(
    ins: ValidatorBytecodeOp,
    base_off: usize,
    bc: &ValidatorBytecode,
    plan: &ValidatorPlan,
    config: &ValidatorConfig,
    rt: &mut ValidatorRuntime,
    input: &[u8],
) -> Result<bool, ProcessingFailure> {
    let off = base_off.saturating_add(ins.byte_off as usize);
    let term_id = NodeId(ins.term_id);
    // Match ordered by hotness on fixed-binary telemetry schemas using `const` opcode patterns.
    match ins.op {
        OP_CHECK_ASCII_U8_ENUM4 => {
            let b = input.get(off).copied().unwrap_or(0);
            if (ins.aux & INT_UNCONSTRAINED_ERROR_ASCII) != 0 && b >= 0x80 {
                return Err(ProcessingFailure {
                    term_id,
                    bit_offset: off.saturating_mul(8),
                    kind: ProcessingFailureKind::NonAsciiChar,
                });
            }
            let cnt = (ins.aux & 0x07) as usize;
            let vals = ins.payload.to_le_bytes();
            let mut matched = false;
            for v in vals.iter().take(cnt) {
                if *v == b {
                    matched = true;
                    break;
                }
            }
            if !matched {
                rt.push_issue(
                    config.max_issues,
                    term_id,
                    ValidationCheckKind::Facet,
                    config.xsd_enum_severity,
                    Some(off),
                );
            }
        }
        OP_CHECK_ASCII => {
            let len = usize::from(ins.arg_u16);
            if !is_ascii_fast(input, off, len) {
                return Err(ProcessingFailure {
                    term_id,
                    bit_offset: off.saturating_mul(8),
                    kind: ProcessingFailureKind::NonAsciiChar,
                });
            }
        }
        OP_CHECK_U8_FIXED => {
            let b = input.get(off).copied().unwrap_or(0);
            if b != (ins.payload as u8) {
                rt.push_issue(
                    config.max_issues,
                    term_id,
                    ValidationCheckKind::FixedValue,
                    config.xsd_fixed_severity,
                    Some(off),
                );
            }
        }
        OP_CHECK_BOOL_U8 => {
            let b = input.get(off).copied().unwrap_or(0);
            let t_rep = ins.payload as u8;
            let f_rep = (ins.payload >> 8) as u8;
            let flags = (ins.payload >> 16) as u8;
            let has_t = (flags & BOOL_HAS_TRUE_REP) != 0;
            let has_f = (flags & BOOL_HAS_FALSE_REP) != 0;
            let bval = dfdl_core::util::decode_binary_boolean_bits(
                u64::from(b),
                8,
                ByteOrder::BigEndian,
                has_t.then_some(u64::from(t_rep)),
                has_f.then_some(u64::from(f_rep)),
            )
            .map_err(|_| ProcessingFailure {
                term_id,
                bit_offset: off.saturating_mul(8),
                kind: ProcessingFailureKind::InvalidBooleanRep,
            })?;
            if (flags & BOOL_HAS_FIXED) != 0 && bval != ((flags & BOOL_FIXED_VAL) != 0) {
                rt.push_issue(
                    config.max_issues,
                    term_id,
                    ValidationCheckKind::FixedValue,
                    config.xsd_fixed_severity,
                    Some(off),
                );
            }
        }
        OP_CHECK_INT_FIXED => {
            let (sv, _) = read_aligned_int(input, off, ins.aux);
            let exp = bc.const_i64.get(ins.payload as usize).copied().unwrap_or(0);
            if sv != exp {
                rt.push_issue(
                    config.max_issues,
                    term_id,
                    ValidationCheckKind::FixedValue,
                    config.xsd_fixed_severity,
                    Some(off),
                );
            }
        }
        OP_CHECK_INT_RANGE => {
            let (sv, _) = read_aligned_int(input, off, ins.aux);
            if let Some(r) = bc.ranges_i64.get(ins.payload as usize) {
                if !r.matches(sv) {
                    rt.push_issue(
                        config.max_issues,
                        term_id,
                        ValidationCheckKind::Facet,
                        config.xsd_facet_severity,
                        Some(off),
                    );
                }
            }
        }
        OP_CHECK_INT_REP_VALUES => {
            let (sv, _) = read_aligned_int(input, off, ins.aux);
            let lo = (ins.payload & 0xFFFF) as usize;
            let len = (ins.payload >> 16) as usize;
            let ok = bc
                .int_lists
                .get(lo..lo.saturating_add(len))
                .is_some_and(|s| s.contains(&sv));
            if !ok {
                return Err(ProcessingFailure {
                    term_id,
                    bit_offset: off.saturating_mul(8),
                    kind: ProcessingFailureKind::InvalidRepValue,
                });
            }
        }
        OP_CHECK_INT_ENUM => {
            let (sv, _) = read_aligned_int(input, off, ins.aux);
            let lo = (ins.payload & 0xFFFF) as usize;
            let len = (ins.payload >> 16) as usize;
            let ok = bc
                .int_lists
                .get(lo..lo.saturating_add(len))
                .is_some_and(|s| s.contains(&sv));
            if !ok {
                rt.push_issue(
                    config.max_issues,
                    term_id,
                    ValidationCheckKind::Facet,
                    config.xsd_enum_severity,
                    Some(off),
                );
            }
        }
        OP_CHECK_BYTES_FIXED | OP_CHECK_ASCII_FIXED => {
            let len = usize::from(ins.arg_u16);
            if let Some(&(so, sl)) = bc.byte_slices.get(ins.payload as usize) {
                let s0 = so as usize;
                let exp = bc.const_bytes.get(s0..s0.saturating_add(sl as usize));
                let got = input.get(off..off.saturating_add(len));
                if exp != got {
                    rt.push_issue(
                        config.max_issues,
                        term_id,
                        ValidationCheckKind::FixedValue,
                        config.xsd_fixed_severity,
                        Some(off),
                    );
                }
            }
        }
        OP_CHECK_FLOAT_RANGE => {
            let (_, rv) = read_aligned_int(input, off, ins.aux);
            let fval = if (ins.aux & INT_WIDTH_MASK) == INT_WIDTH_8 {
                f64::from_bits(rv)
            } else {
                f64::from(f32::from_bits(rv as u32))
            };
            if let Some(r) = bc.ranges_f64.get(ins.payload as usize) {
                if !super::engine::check_f64_range(fval, *r) {
                    rt.push_issue(
                        config.max_issues,
                        term_id,
                        ValidationCheckKind::Facet,
                        config.xsd_facet_severity,
                        Some(off),
                    );
                }
            }
        }
        OP_RETAIN_SLOT_INT => {
            let (sv, rv) = read_aligned_int(input, off, ins.aux);
            let cs = if (ins.aux & INT_SIGNED) != 0 {
                CompactScalar::Signed(sv)
            } else {
                CompactScalar::Unsigned(rv)
            };
            write_retained_slot(
                rt,
                term_id,
                off.saturating_mul(8),
                dfdl_core::kernel::state::ValueSlotId(ins.payload),
                cs,
            )?;
        }
        OP_FIXED_ARRAY_CHECK => {
            if let Some(spec) = bc.array_specs.get(ins.byte_off as usize) {
                for i in 0..spec.count {
                    let elem_base = (spec.start_byte as usize)
                        .saturating_add((i as usize).saturating_mul(spec.stride_bytes as usize));
                    let _ =
                        exec_single_bc_op(spec.elem_op, elem_base, bc, plan, config, rt, input)?;
                }
            }
        }
        OP_FALLBACK_OP => {
            if let Some(orig) = plan.ops().get(ins.byte_off as usize) {
                let mut consumed = 0usize;
                let total_bits = input.len().saturating_mul(8);
                exec_ops(
                    core::slice::from_ref(orig),
                    config,
                    rt,
                    input,
                    total_bits,
                    0,
                    &mut consumed,
                )?;
            }
        }
        OP_HALT => return Ok(false),
        _ => {}
    }
    Ok(true)
}

/// Executes a choice-free exact-byte-length [`ValidatorBytecode`] tape directly over `input`.
///
/// Caller guarantees `input.len() == exact_bytes`.
#[inline]
pub(crate) fn exec_bytecode_exact(
    bc: &ValidatorBytecode,
    plan: &ValidatorPlan,
    config: &ValidatorConfig,
    rt: &mut ValidatorRuntime,
    input: &[u8],
) -> Result<(), ProcessingFailure> {
    // Dispatch `OP_HALT` directly inside `exec_single_bc_op` to eliminate a separate branch per op.
    for &ins in bc.ops.iter() {
        if !exec_single_bc_op(ins, 0, bc, plan, config, rt, input)? {
            return Ok(());
        }
    }
    Ok(())
}

/// Resolves a schema element's local name from `schema` for disassembly output.
fn term_name_or_placeholder(schema: Option<&dfdl_sir::SemanticSchema>, term_id: u32) -> &str {
    schema
        .and_then(|s| s.semantic_term(NodeId(term_id)))
        .map_or("<term>", |t| t.name.local_name.as_str())
}

/// Maps a raw `VmOp` byte tag to its human-readable mnemonic.
const fn vm_op_mnemonic(op: u8) -> &'static str {
    match op {
        OP_CHECK_U8_FIXED => "CheckU8Fixed",
        OP_CHECK_INT_FIXED => "CheckIntFixed",
        OP_CHECK_INT_RANGE => "CheckIntRange",
        OP_CHECK_INT_REP_VALUES => "CheckIntRepValues",
        OP_CHECK_INT_ENUM => "CheckIntEnum",
        OP_CHECK_BOOL_U8 => "CheckBoolU8",
        OP_CHECK_ASCII => "CheckAscii",
        OP_CHECK_ASCII_U8_ENUM4 => "CheckAsciiU8Enum4",
        OP_CHECK_BYTES_FIXED => "CheckBytesFixed",
        OP_CHECK_ASCII_FIXED => "CheckAsciiFixed",
        OP_CHECK_FLOAT_RANGE => "CheckFloatRange",
        OP_RETAIN_SLOT_INT => "RetainSlotInt",
        OP_FIXED_ARRAY_CHECK => "FixedArrayCheck",
        OP_FALLBACK_OP => "FallbackOp",
        OP_HALT => "Halt",
        _ => "Unknown",
    }
}

/// Formats integer width/endian/signedness flag bits from `ValidatorBytecodeOp::aux`.
fn fmt_int_aux(aux: u8) -> &'static str {
    match (
        aux & INT_WIDTH_MASK,
        (aux & INT_BIG_ENDIAN) != 0,
        (aux & INT_SIGNED) != 0,
    ) {
        (INT_WIDTH_1, _, false) => "u8",
        (INT_WIDTH_1, _, true) => "i8",
        (INT_WIDTH_2, true, false) => "u16be",
        (INT_WIDTH_2, false, false) => "u16le",
        (INT_WIDTH_2, true, true) => "i16be",
        (INT_WIDTH_2, false, true) => "i16le",
        (INT_WIDTH_4, true, false) => "u32be",
        (INT_WIDTH_4, false, false) => "u32le",
        (INT_WIDTH_4, true, true) => "i32be",
        (INT_WIDTH_4, false, true) => "i32le",
        (INT_WIDTH_8, true, false) => "u64be",
        (INT_WIDTH_8, false, false) => "u64le",
        (INT_WIDTH_8, true, true) => "i64be",
        (INT_WIDTH_8, false, true) => "i64le",
        _ => "?",
    }
}

/// Formats a single byte as printable ASCII if in `0x20..=0x7E`, else hex `0xXX`.
fn fmt_byte_char(out: &mut String, b: u8) {
    if (0x20..=0x7E).contains(&b) {
        let _ = write!(out, "'{}'", b as char);
    } else {
        let _ = write!(out, "0x{:02X}", b);
    }
}

impl ValidatorBytecode {
    /// Formats a human-readable disassembly of the 16-byte VM tape and its side-tables.
    ///
    /// Intended for audit and review; runs cleanly under `#![no_std]` (`alloc` only).
    pub(crate) fn disassemble(
        &self,
        schema: Option<&dfdl_sir::SemanticSchema>,
        high_level_ops: &[ValidatorOp],
    ) -> String {
        let mut out = String::new();
        let tape_bytes = self.ops.len().saturating_mul(16);
        let _ = writeln!(
            out,
            "=== Stage 2: 16-Byte ValidatorBytecode Tape ({} ops, {} B, exact_bytes={:?}, all_native={}) ===",
            self.ops.len(),
            tape_bytes,
            self.exact_bytes,
            self.all_native
        );
        let _ = writeln!(
            out,
            "  PC | Raw (op aux arg  off   tid  payload ) | Mnemonic           | Field            | Semantics"
        );
        let _ = writeln!(
            out,
            "-----+-----------------------------------------+--------------------+------------------+------------------------------------------"
        );
        for (pc, ins) in self.ops.iter().enumerate() {
            let mnem = vm_op_mnemonic(ins.op);
            let name = if ins.op == OP_HALT {
                "-"
            } else {
                term_name_or_placeholder(schema, ins.term_id)
            };
            let _ = write!(
                out,
                " {:>3} | {:>2} {:>3} {:>3} {:>4} {:>4}  {:08X} | {:<18} | {:<16} | ",
                pc,
                ins.op,
                ins.aux,
                ins.arg_u16,
                ins.byte_off,
                ins.term_id,
                ins.payload,
                mnem,
                name
            );
            match ins.op {
                OP_CHECK_U8_FIXED => {
                    let b = (ins.payload & 0xFF) as u8;
                    let _ = write!(out, "byte[{}] == {} (0x{:02X})", ins.byte_off, b, b);
                    if (0x20..=0x7E).contains(&b) {
                        let _ = write!(out, " ('{}')", b as char);
                    }
                }
                OP_CHECK_INT_FIXED => {
                    let val = self.const_i64.get(ins.payload as usize).copied();
                    let _ = write!(
                        out,
                        "{} @ byte[{}] == const_i64[{}] ({:?})",
                        fmt_int_aux(ins.aux),
                        ins.byte_off,
                        ins.payload,
                        val
                    );
                }
                OP_CHECK_INT_RANGE => {
                    let r = self.ranges_i64.get(ins.payload as usize).copied();
                    let _ = write!(
                        out,
                        "{} @ byte[{}] in ranges_i64[{}] ({:?})",
                        fmt_int_aux(ins.aux),
                        ins.byte_off,
                        ins.payload,
                        r
                    );
                }
                OP_CHECK_INT_REP_VALUES | OP_CHECK_INT_ENUM => {
                    let off = (ins.payload & 0xFFFF) as usize;
                    let len = (ins.payload >> 16) as usize;
                    let slice = self.int_lists.get(off..off.saturating_add(len));
                    let _ = write!(
                        out,
                        "{} @ byte[{}] in int_lists[{}..{}] ({:?})",
                        fmt_int_aux(ins.aux),
                        ins.byte_off,
                        off,
                        off.saturating_add(len),
                        slice
                    );
                }
                OP_CHECK_BOOL_U8 => {
                    let t_b = (ins.payload & 0xFF) as u8;
                    let f_b = ((ins.payload >> 8) & 0xFF) as u8;
                    let flags = ((ins.payload >> 16) & 0xFF) as u8;
                    let fixed_v = (flags & BOOL_FIXED_VAL) != 0;
                    let _ = write!(
                        out,
                        "bool u8 @ byte[{}] flags=0x{:02X} (true={}:{}, false={}:{}, fixed={}:{})",
                        ins.byte_off,
                        flags,
                        (flags & BOOL_HAS_TRUE_REP) != 0,
                        t_b,
                        (flags & BOOL_HAS_FALSE_REP) != 0,
                        f_b,
                        (flags & BOOL_HAS_FIXED) != 0,
                        fixed_v
                    );
                }
                OP_CHECK_ASCII => {
                    let _ = write!(
                        out,
                        "bytes[{}..{}] strict 7-bit US-ASCII (<= 0x7F)",
                        ins.byte_off,
                        ins.byte_off.saturating_add(u32::from(ins.arg_u16))
                    );
                    if (ins.aux & INT_UNCONSTRAINED_ERROR_ASCII) != 0 {
                        let _ = write!(out, " [unconstrained]");
                    }
                }
                OP_CHECK_ASCII_U8_ENUM4 => {
                    let count = ((ins.aux & 0x07) as usize).min(4);
                    let bytes = ins.payload.to_le_bytes();
                    let _ = write!(out, "byte[{}] in ASCII enum {{", ins.byte_off);
                    for (i, &b) in bytes.iter().take(count).enumerate() {
                        if i > 0 {
                            let _ = write!(out, ", ");
                        }
                        fmt_byte_char(&mut out, b);
                    }
                    let _ = write!(out, "}}");
                    if (ins.aux & INT_UNCONSTRAINED_ERROR_ASCII) != 0 {
                        let _ = write!(out, " [error_non_ascii]");
                    }
                }
                OP_CHECK_BYTES_FIXED | OP_CHECK_ASCII_FIXED => {
                    if let Some(&(off, len)) = self.byte_slices.get(ins.payload as usize) {
                        let slice = self
                            .const_bytes
                            .get(off as usize..(off.saturating_add(len)) as usize)
                            .unwrap_or(&[]);
                        let _ = write!(
                            out,
                            "bytes[{}..{}] == byte_slices[{}] (len={}, {:02X?})",
                            ins.byte_off,
                            ins.byte_off.saturating_add(len),
                            ins.payload,
                            len,
                            slice
                        );
                    }
                }
                OP_CHECK_FLOAT_RANGE => {
                    let kind = if (ins.aux & INT_WIDTH_MASK) == INT_WIDTH_8 {
                        "f64"
                    } else {
                        "f32"
                    };
                    let bo = if (ins.aux & INT_BIG_ENDIAN) != 0 {
                        "be"
                    } else {
                        "le"
                    };
                    let _ = write!(
                        out,
                        "{}{} @ byte[{}] in ranges_f64[{}]",
                        kind, bo, ins.byte_off, ins.payload
                    );
                }
                OP_RETAIN_SLOT_INT => {
                    let _ = write!(
                        out,
                        "slot[{}] = {} @ byte[{}]",
                        ins.payload,
                        fmt_int_aux(ins.aux),
                        ins.byte_off
                    );
                }
                OP_FIXED_ARRAY_CHECK => {
                    if let Some(spec) = self.array_specs.get(ins.byte_off as usize) {
                        let _ = write!(
                            out,
                            "array_specs[{}]: start={}, stride={}, count={}, elem={}",
                            ins.byte_off,
                            spec.start_byte,
                            spec.stride_bytes,
                            spec.count,
                            vm_op_mnemonic(spec.elem_op.op)
                        );
                    }
                }
                OP_FALLBACK_OP => {
                    let exists = high_level_ops.get(ins.byte_off as usize).is_some();
                    let _ = write!(
                        out,
                        "delegate exec_ops[{}] (present={})",
                        ins.byte_off, exists
                    );
                }
                OP_HALT => {
                    let _ = write!(out, "end of validation tape");
                }
                _ => {
                    let _ = write!(out, "unknown opcode");
                }
            }
            let _ = writeln!(out);
        }

        // Dump populated side-tables (omit empty tables for readability).
        let _ = writeln!(out, "\n=== Stage 3: ValidatorBytecode Side-Tables ===");
        let mut any_table = false;
        if !self.const_i64.is_empty() {
            any_table = true;
            let _ = writeln!(out, "  const_i64: {:?}", self.const_i64);
        }
        if !self.ranges_i64.is_empty() {
            any_table = true;
            let _ = writeln!(out, "  ranges_i64: {:?}", self.ranges_i64);
        }
        if !self.ranges_f64.is_empty() {
            any_table = true;
            let _ = writeln!(out, "  ranges_f64: {:?}", self.ranges_f64);
        }
        if !self.int_lists.is_empty() {
            any_table = true;
            let _ = writeln!(out, "  int_lists: {:?}", self.int_lists);
        }
        if !self.byte_slices.is_empty() {
            any_table = true;
            let _ = writeln!(
                out,
                "  byte_slices: {:?}, const_bytes ({} B): {:02X?}",
                self.byte_slices,
                self.const_bytes.len(),
                self.const_bytes
            );
        }
        if !self.array_specs.is_empty() {
            any_table = true;
            let _ = writeln!(out, "  array_specs: {:?}", self.array_specs);
        }
        if !any_table {
            let _ = writeln!(
                out,
                "  (all side-tables empty — every operand is inline in the 16-byte instructions)"
            );
        }
        out
    }
}
