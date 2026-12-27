//! Inverted-control executors for [`FixedBinarySequencePlan`] across tree and arena engines.
//!
//! # Architecture Role
//! Collapses all 4 fixed-binary sequence engines (`ParserEngine`, `DirectArenaParser`,
//! `UnparserEngine`, `DirectArenaUnparser`) onto 2 monomorphized generic executors:
//! - [`exec_fixed_binary_parse`] over [`FixedBinaryParseSink`] (1 `emit` method)
//! - [`exec_fixed_binary_unparse`] over [`FixedBinaryUnparseCursor`] (read-only value access)
//!
//! All codec dispatch, aligned-slice fast paths, stack/heap byte staging buffers, and wire
//! encoding live **once** in this module. Each engine adapter shrinks to ~45–85 lines mapping
//! between [`FixedWireValue`] / [`FixedUnparseValue`] and its infoset representation.
//!
//! # Key Invariants
//! - **Zero-mutation fallback**: Parse EOF or unparse `Fallback` mismatch returns `Ok(false)` /
//!   `Ok(None)` before mutating the stream cursor or infoset sink.
//! - **Cursor-parity on error**: Aligned-slice parse errors advance `off` past the failing
//!   occurrence and call `reader.skip_bits(off * 8)` before returning `err`.
//! - **Pre-alignment invariant**: Callers must satisfy `fb.required_alignment_bits` (`AUD-F01`).
//!
//! # Normative References
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`byteOrder`)
//! - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (`bitOrder`)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence groups)

use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::arena::ArenaValue;
use dfdl_core::infoset::{DfdlSimpleType, DfdlValue};
use dfdl_core::types::QName;
use dfdl_io::{BitOrder, BitReader, BitWriter, ByteOrder, ByteSink, ByteSource};
use dfdl_sir::semantic::{
    CalendarPlanId, FixedBinaryFieldStep, FixedBinaryScalarCodec, FixedBinarySequencePlan,
    SemanticSchema, SemanticTerm,
};
use dfdl_sir::types::TextJustification;

use crate::shared::binary_scalar::{
    decode_aligned_raw_u64, decode_binary_boolean_bits, effective_int_byte_order_parse,
    encode_aligned_int_slice, encode_bcd_layout, encode_bcd_layout_arena,
    encode_binary_boolean_bits, encode_fixed_ascii_padded_with_policy, encode_ieee_float32_bits,
    encode_ieee_float64_bits, needs_byte_swap_unparse, reorder_float32_bits_parse,
    reorder_float64_bits_parse, trim_fixed_ascii_slice, write_ordered_binary_int,
};

/// Error wrapper signaling whether the failing occurrence's byte span must be committed to
/// the reader cursor before returning `err`.
#[derive(Debug)]
pub struct StepEmitError {
    /// Underlying decode, validation, or infoset error.
    pub err: DFDLError,
    /// `true` for wire-level decode failures; `false` for internal or capacity errors.
    pub advance_cursor: bool,
}

impl StepEmitError {
    /// Creates an error that advances the reader cursor past the failing occurrence.
    #[inline]
    pub const fn decode(err: DFDLError) -> Self {
        Self {
            err,
            advance_cursor: true,
        }
    }

    /// Creates an error that leaves the reader cursor at the start of the occurrence.
    #[inline]
    pub const fn fatal(err: DFDLError) -> Self {
        Self {
            err,
            advance_cursor: false,
        }
    }
}

/// Pre-resolved runtime options passed to [`exec_fixed_binary_parse`].
#[derive(Debug, Clone, Copy)]
pub struct FixedBinaryParseOptions {
    /// Effective alignment bit position (layer-relative on `ParserEngine`, stream position on arena).
    pub align_bit_pos: usize,
    /// `true` when validation mode is `Limited` or `Full`.
    pub validate: bool,
    /// `true` when runtime calendar language/timezone overrides prevent strict BCD slice decoding.
    pub has_calendar_overrides: bool,
}

/// Per-occurrence immutable context passed to [`FixedBinaryParseEmitter::emit`].
#[derive(Clone, Copy)]
pub struct ParseStepCtx<'a> {
    /// Compiled immutable semantic schema.
    pub schema: &'a SemanticSchema,
    /// Active fixed-binary field step descriptor.
    pub step: &'a FixedBinaryFieldStep,
    /// 0-based start bit offset of the occurrence in the input bitstream.
    pub start_bit: usize,
    /// Validation term when `validate && step.has_facets`.
    pub step_term: Option<&'a SemanticTerm>,
}

/// Decoded wire value pushed from [`exec_fixed_binary_parse`] to any [`FixedBinaryParseEmitter`].
#[derive(Clone, Copy)]
pub enum FixedWireValue<'a> {
    /// Byte-aligned 1/2/4/8-byte integer slice.
    IntSlice {
        /// Target XSD integer simple type.
        simple_type: DfdlSimpleType,
        /// Effective byte order for slice decoding.
        byte_order: ByteOrder,
        /// Wire bytes of length `bits_per_occ / 8`.
        bytes: &'a [u8],
    },
    /// Bit-level integer read via `BitReader::read_bits`.
    IntBits {
        /// Target XSD integer simple type.
        simple_type: DfdlSimpleType,
        /// Raw unsigned bit pattern.
        raw: u64,
        /// Field width in bits.
        bits: usize,
        /// Effective integer byte order.
        byte_order: ByteOrder,
    },
    /// Decoded IEEE-754 `f32`.
    Float(f32),
    /// Decoded IEEE-754 `f64`.
    Double(f64),
    /// Decoded binary boolean.
    Bool(bool),
    /// Pre-trimmed fixed ASCII byte slice.
    AsciiTrimmed {
        /// Trimmed raw bytes.
        bytes: &'a [u8],
        /// `true` when `encodingErrorPolicy="replace"`.
        replace_invalid: bool,
    },
    /// Raw packed-BCD calendar byte slice (`strict_aligned == true` on the aligned-slice fast path).
    BcdCalendar {
        /// Target XSD calendar simple type.
        simple_type: DfdlSimpleType,
        /// Compiled calendar plan handle.
        calendar_id: CalendarPlanId,
        /// Wire bytes of length `byte_len`.
        bytes: &'a [u8],
        /// `true` when prechecked for strict compiled `BcdNumericLayout` slice decoding.
        strict_aligned: bool,
    },
}

/// Single-method sink emitting decoded [`FixedWireValue`] occurrences into an infoset or batch.
pub trait FixedBinaryParseEmitter {
    /// Consumes a single decoded occurrence and validates it when `ctx.step_term` is `Some`.
    fn emit(&mut self, ctx: ParseStepCtx<'_>, val: FixedWireValue<'_>)
        -> Result<(), StepEmitError>;

    /// Finalizes a batch writer (no-op for unbatched tree sinks).
    #[inline]
    fn finish(self)
    where
        Self: Sized,
    {
    }
}

/// Parse sink abstraction bridged over `InfosetBuilder` and `InfosetArena`.
pub trait FixedBinaryParseSink: FixedBinaryParseEmitter {
    /// Batch handle used during the zero-vtable contiguous byte-slice fast path.
    type Batch<'b>: FixedBinaryParseEmitter
    where
        Self: 'b;

    /// Hint reserving child capacity for `total_occurrences` before parsing begins.
    #[inline]
    fn reserve_occurrences(&mut self, _total_occurrences: usize) {}

    /// Opens an aligned batch if pre-reservation succeeds; `None` falls through to bit-level I/O.
    fn try_begin_aligned_batch(&mut self, total_occurrences: usize) -> Option<Self::Batch<'_>>;
}

/// Reads `len` bytes from `reader` into `stack` (when small enough) or `heap` (fallible reserve).
fn read_staged_bytes<'s, B: ByteSource + ?Sized>(
    reader: &mut BitReader<B>,
    len: usize,
    stack: &'s mut [u8],
    heap: &'s mut Vec<u8>,
    oom_msg: &'static str,
) -> DFDLResult<&'s [u8]> {
    if let Some(sub) = stack.get_mut(..len) {
        reader.read_bytes(sub)?;
        Ok(sub)
    } else {
        heap.clear();
        heap.try_reserve_exact(len)
            .map_err(|_| DFDLError::limit_static(dfdl_types::LimitKind::OutOfMemory, oom_msg))?;
        heap.resize(len, 0);
        reader.read_bytes(heap.as_mut_slice())?;
        Ok(heap.as_slice())
    }
}

/// Executes a [`FixedBinarySequencePlan`] into any [`FixedBinaryParseSink`].
///
/// Returns `Ok(true)` when committed, or `Ok(false)` before mutating state if preconditions fail.
pub fn exec_fixed_binary_parse<B: ByteSource + ?Sized, S: FixedBinaryParseSink>(
    schema: &SemanticSchema,
    reader: &mut BitReader<B>,
    fb: &FixedBinarySequencePlan,
    opts: FixedBinaryParseOptions,
    sink: &mut S,
) -> DFDLResult<bool> {
    if reader.bit_order() != fb.bit_order
        || !opts
            .align_bit_pos
            .is_multiple_of(fb.required_alignment_bits)
        || reader.available_bits() < fb.total_bits
    {
        return Ok(false);
    }

    sink.reserve_occurrences(fb.total_occurrences.min(256));

    let can_use_aligned_slice = fb.all_byte_aligned
        && fb.all_bcd_strict_compiled
        && reader.is_byte_aligned()
        && !opts.has_calendar_overrides;

    if can_use_aligned_slice {
        let total_bytes = fb.total_bits / 8;
        if let Some(wire) = reader
            .peek_bytes(total_bytes)
            .filter(|w| w.len() == total_bytes)
        {
            if let Some(mut batch) = sink.try_begin_aligned_batch(fb.total_occurrences) {
                let base_bit = reader.position().0;
                let mut off: usize = 0;
                let mut slice_err: Option<DFDLError> = None;

                'aligned: for step in &fb.steps {
                    let occ_bytes = step.bits_per_occ / 8;
                    let step_term = if opts.validate && step.has_facets {
                        match schema.semantic_term(step.term_id) {
                            Some(t) => Some(t),
                            None => {
                                slice_err = Some(DFDLError::internal_invariant_static(
                                    "Missing SemanticTerm for validation step",
                                ));
                                break 'aligned;
                            }
                        }
                    } else {
                        None
                    };
                    for _occ in 0..step.repeat_count {
                        let start_bit = base_bit.saturating_add(off.saturating_mul(8));
                        let Some(occ_slice) = wire.get(off..off.saturating_add(occ_bytes)) else {
                            slice_err = Some(DFDLError::internal_invariant_static(
                                "Fixed-binary aligned wire slice out of bounds",
                            ));
                            break 'aligned;
                        };
                        let ctx = ParseStepCtx {
                            schema,
                            step,
                            start_bit,
                            step_term,
                        };
                        let decoded = match step.codec {
                            FixedBinaryScalarCodec::Int {
                                simple_type,
                                byte_order,
                                ..
                            } => Ok(FixedWireValue::IntSlice {
                                simple_type,
                                byte_order,
                                bytes: occ_slice,
                            }),
                            FixedBinaryScalarCodec::Float32 { byte_order } => {
                                <[u8; 4]>::try_from(occ_slice)
                                    .map(|arr| {
                                        FixedWireValue::Float(match byte_order {
                                            ByteOrder::BigEndian => f32::from_be_bytes(arr),
                                            ByteOrder::LittleEndian => f32::from_le_bytes(arr),
                                        })
                                    })
                                    .map_err(|_| {
                                        StepEmitError::fatal(DFDLError::internal_invariant_static(
                                            "Fixed-binary aligned Float32 slice width mismatch",
                                        ))
                                    })
                            }
                            FixedBinaryScalarCodec::Float64 { byte_order } => {
                                <[u8; 8]>::try_from(occ_slice)
                                    .map(|arr| {
                                        FixedWireValue::Double(match byte_order {
                                            ByteOrder::BigEndian => f64::from_be_bytes(arr),
                                            ByteOrder::LittleEndian => f64::from_le_bytes(arr),
                                        })
                                    })
                                    .map_err(|_| {
                                        StepEmitError::fatal(DFDLError::internal_invariant_static(
                                            "Fixed-binary aligned Float64 slice width mismatch",
                                        ))
                                    })
                            }
                            FixedBinaryScalarCodec::Bool {
                                byte_order,
                                true_rep,
                                false_rep,
                                ..
                            } => match decode_aligned_raw_u64(occ_slice, byte_order) {
                                Some(raw_u64) => decode_binary_boolean_bits(
                                    raw_u64,
                                    step.bits_per_occ,
                                    ByteOrder::BigEndian,
                                    true_rep,
                                    false_rep,
                                )
                                .map(FixedWireValue::Bool)
                                .map_err(StepEmitError::decode),
                                None => {
                                    Err(StepEmitError::fatal(DFDLError::internal_invariant_static(
                                        "Fixed-binary aligned boolean slice width mismatch",
                                    )))
                                }
                            },
                            FixedBinaryScalarCodec::FixedAsciiString {
                                replace_invalid,
                                trim_pad_byte,
                                justification,
                                ..
                            } => Ok(FixedWireValue::AsciiTrimmed {
                                bytes: trim_fixed_ascii_slice(
                                    occ_slice,
                                    trim_pad_byte,
                                    justification,
                                ),
                                replace_invalid,
                            }),
                            FixedBinaryScalarCodec::BinaryBcdCalendar {
                                simple_type,
                                calendar_id,
                                ..
                            } => Ok(FixedWireValue::BcdCalendar {
                                simple_type,
                                calendar_id,
                                bytes: occ_slice,
                                strict_aligned: true,
                            }),
                        };
                        match decoded.and_then(|val| batch.emit(ctx, val)) {
                            Ok(()) => off = off.saturating_add(occ_bytes),
                            Err(se) => {
                                if se.advance_cursor {
                                    off = off.saturating_add(occ_bytes);
                                }
                                slice_err = Some(se.err);
                                break 'aligned;
                            }
                        }
                    }
                }
                batch.finish();
                if off > 0 {
                    reader.skip_bits(off.saturating_mul(8))?;
                }
                if let Some(err) = slice_err {
                    return Err(err);
                }
                return Ok(true);
            }
        }
    }

    // Bit-level fallback (unaligned cursor, sub-byte steps, chunked reader, or non-strict BCD).
    let mut ascii_stack = [0u8; 64];
    let mut bcd_stack = [0u8; 16];
    let mut heap_buf = Vec::new();
    for step in &fb.steps {
        let step_term = if opts.validate && step.has_facets {
            Some(schema.semantic_term(step.term_id).ok_or_else(|| {
                DFDLError::internal_invariant_static("Missing SemanticTerm for validation step")
            })?)
        } else {
            None
        };
        for _occ in 0..step.repeat_count {
            let ctx = ParseStepCtx {
                schema,
                step,
                start_bit: reader.position().0,
                step_term,
            };
            let val = match step.codec {
                FixedBinaryScalarCodec::Int {
                    simple_type,
                    bits,
                    byte_order,
                    ..
                } => {
                    let bits_usize = usize::from(bits);
                    let raw = reader.read_bits(bits_usize)?;
                    FixedWireValue::IntBits {
                        simple_type,
                        raw,
                        bits: bits_usize,
                        byte_order: effective_int_byte_order_parse(byte_order, fb.bit_order),
                    }
                }
                FixedBinaryScalarCodec::Float32 { byte_order } => {
                    let raw_u32 = reader.read_bits(32)? as u32;
                    let int_bo = effective_int_byte_order_parse(byte_order, fb.bit_order);
                    FixedWireValue::Float(f32::from_bits(reorder_float32_bits_parse(
                        raw_u32, int_bo,
                    )))
                }
                FixedBinaryScalarCodec::Float64 { byte_order } => {
                    let raw_u64 = reader.read_bits(64)?;
                    let int_bo = effective_int_byte_order_parse(byte_order, fb.bit_order);
                    FixedWireValue::Double(f64::from_bits(reorder_float64_bits_parse(
                        raw_u64, int_bo,
                    )))
                }
                FixedBinaryScalarCodec::Bool {
                    bits,
                    byte_order,
                    true_rep,
                    false_rep,
                } => {
                    let bits_usize = usize::from(bits);
                    let raw_u64 = reader.read_bits(bits_usize)?;
                    let int_bo = effective_int_byte_order_parse(byte_order, fb.bit_order);
                    FixedWireValue::Bool(decode_binary_boolean_bits(
                        raw_u64, bits_usize, int_bo, true_rep, false_rep,
                    )?)
                }
                FixedBinaryScalarCodec::FixedAsciiString {
                    byte_len,
                    replace_invalid,
                    trim_pad_byte,
                    justification,
                    ..
                } => {
                    let Ok(len) = usize::try_from(byte_len) else {
                        return Err(DFDLError::limit_static(
                            dfdl_types::LimitKind::TunableLimit,
                            "Fixed ASCII field length exceeds addressable usize",
                        ));
                    };
                    let slice = read_staged_bytes(
                        reader,
                        len,
                        &mut ascii_stack,
                        &mut heap_buf,
                        "Implementation Limit: Fixed ASCII field allocation failed",
                    )?;
                    FixedWireValue::AsciiTrimmed {
                        bytes: trim_fixed_ascii_slice(slice, trim_pad_byte, justification),
                        replace_invalid,
                    }
                }
                FixedBinaryScalarCodec::BinaryBcdCalendar {
                    simple_type,
                    byte_len,
                    calendar_id,
                    ..
                } => {
                    let Ok(len) = usize::try_from(byte_len) else {
                        return Err(DFDLError::limit_static(
                            dfdl_types::LimitKind::TunableLimit,
                            "Fixed BCD calendar field length exceeds addressable usize",
                        ));
                    };
                    let slice = read_staged_bytes(
                        reader,
                        len,
                        &mut bcd_stack,
                        &mut heap_buf,
                        "Implementation Limit: BCD field allocation failed",
                    )?;
                    FixedWireValue::BcdCalendar {
                        simple_type,
                        calendar_id,
                        bytes: slice,
                        strict_aligned: false,
                    }
                }
            };
            sink.emit(ctx, val).map_err(|se| se.err)?;
        }
    }
    Ok(true)
}

/// Shared bit-width range check for signed two's-complement integers inside `FixedBinaryScalarCodec::Int`.
#[inline]
#[must_use]
pub fn signed_int_fits_bits(val: i128, bits: u8) -> bool {
    if bits == 0 {
        return false;
    }
    if bits >= 64 {
        return true;
    }
    let half = 1i128
        .checked_shl(u32::from(bits.saturating_sub(1)))
        .unwrap_or(i128::MAX);
    val >= 0i128.saturating_sub(half) && val <= half.saturating_sub(1)
}

/// Shared bit-width range check for unsigned integers inside `FixedBinaryScalarCodec::Int`.
#[inline]
#[must_use]
pub fn unsigned_int_fits_bits(val: u64, bits: u8) -> bool {
    if bits == 0 {
        return false;
    }
    bits >= 64 || val <= (1u64 << u32::from(bits)).saturating_sub(1)
}

/// Writes a fixed-length ASCII string (zero-copy fast path + 64-byte stack buffer + fallible heap).
pub fn write_fixed_ascii_padded_to_writer<BS: ByteSink + ?Sized>(
    writer: &mut BitWriter<BS>,
    s: &str,
    len_usize: usize,
    pad_byte: Option<u8>,
    justification: TextJustification,
    replace_invalid: bool,
) -> DFDLResult<()> {
    if s.len() == len_usize && s.is_ascii() {
        return writer.write_bytes(s.as_bytes());
    }
    let mut stack = [0u8; 64];
    let mut heap = Vec::new();
    let dst: &mut [u8] = if let Some(sub) = stack.get_mut(..len_usize) {
        sub
    } else {
        heap.try_reserve_exact(len_usize).map_err(|_| {
            DFDLError::limit_static(
                dfdl_types::LimitKind::OutOfMemory,
                "Implementation Limit: Fixed ASCII field allocation failed",
            )
        })?;
        heap.resize(len_usize, 0);
        heap.as_mut_slice()
    };
    if !encode_fixed_ascii_padded_with_policy(dst, s, pad_byte, justification, replace_invalid) {
        return Err(DFDLError::unparse_static(
            dfdl_types::UnparseKind::ConversionFailed,
            "Unparse Error: Invalid fixed ASCII padding",
        ));
    }
    writer.write_bytes(dst)
}

/// Borrowed scalar value supplied by a [`FixedBinaryUnparseCursor`] to [`exec_fixed_binary_unparse`].
#[derive(Clone, Copy)]
pub enum FixedUnparseValue<'a> {
    /// Pre-extracted raw integer bit pattern.
    Int(u64),
    /// IEEE-754 `f32`.
    Float(f32),
    /// IEEE-754 `f64`.
    Double(f64),
    /// Binary boolean value.
    Bool(bool),
    /// ASCII/text string slice for `FixedAsciiString`.
    Str(&'a str),
    /// Tree-infoset calendar value (`Date`, `Time`, or `DateTime`).
    TreeCalendar(&'a DfdlValue),
    /// Arena-infoset calendar value paired with the arena's byte slab.
    ArenaCalendar {
        /// Calendar value (`Date`/`Time`/`DateTime` or raw variant).
        value: ArenaValue,
        /// Arena string/byte slab slice.
        slab: &'a [u8],
    },
}

/// Read-only cursor bridged over `InfosetElement::children` (Fallback) and `InfosetArena` (Strict).
pub trait FixedBinaryUnparseCursor {
    /// Fallback mode: validates child at `offset` against `step` and returns its scalar value.
    fn read_fallback_at(
        &self,
        _offset: usize,
        _step: &FixedBinaryFieldStep,
    ) -> Option<FixedUnparseValue<'_>> {
        None
    }

    /// Strict mode: advances cursor by 1 child, verifying `expected_name` and `codec`.
    fn take_strict_next(
        &mut self,
        _expected_name: &QName,
        _codec: &FixedBinaryScalarCodec,
    ) -> DFDLResult<()> {
        Err(DFDLError::internal_invariant_static(
            "take_strict_next called on Fallback cursor",
        ))
    }

    /// Strict mode: returns the scalar value captured by the most recent `take_strict_next`.
    fn current_strict(&self) -> Option<FixedUnparseValue<'_>> {
        None
    }

    /// Strict mode: validates the current child when `validate && step.has_facets`.
    #[inline]
    fn validate_current(
        &mut self,
        _schema: &SemanticSchema,
        _step_term: Option<&SemanticTerm>,
    ) -> DFDLResult<()> {
        Ok(())
    }
}

/// Controls mismatch handling inside [`exec_fixed_binary_unparse`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixedBinaryUnparseMode {
    /// Zero-mutation fallback (`Ok(None)`) for `UnparserEngine`.
    Fallback,
    /// Strict error reporting with 256-byte chunked streaming for `DirectArenaUnparser`.
    Strict,
}

/// Encodes one [`FixedUnparseValue`] into an aligned byte slice `dst`.
fn encode_aligned_value(
    schema: &SemanticSchema,
    bit_order: BitOrder,
    bits_per_occ: usize,
    codec: &FixedBinaryScalarCodec,
    val: FixedUnparseValue<'_>,
    dst: &mut [u8],
) -> bool {
    match (*codec, val) {
        (FixedBinaryScalarCodec::Int { byte_order, .. }, FixedUnparseValue::Int(raw)) => {
            encode_aligned_int_slice(dst, raw, byte_order)
        }
        (FixedBinaryScalarCodec::Float32 { byte_order }, FixedUnparseValue::Float(f)) => {
            let ordered =
                encode_ieee_float32_bits(f, needs_byte_swap_unparse(byte_order, bit_order));
            dst.first_chunk_mut::<4>().is_some_and(|c| {
                *c = ordered.to_be_bytes();
                true
            })
        }
        (FixedBinaryScalarCodec::Float64 { byte_order }, FixedUnparseValue::Double(d)) => {
            let ordered =
                encode_ieee_float64_bits(d, needs_byte_swap_unparse(byte_order, bit_order));
            dst.first_chunk_mut::<8>().is_some_and(|c| {
                *c = ordered.to_be_bytes();
                true
            })
        }
        (
            FixedBinaryScalarCodec::Bool {
                byte_order,
                true_rep,
                false_rep,
                ..
            },
            FixedUnparseValue::Bool(b),
        ) => {
            let raw = encode_binary_boolean_bits(b, bits_per_occ, true_rep, false_rep);
            encode_aligned_int_slice(dst, raw, byte_order)
        }
        (
            FixedBinaryScalarCodec::FixedAsciiString {
                replace_invalid,
                pad_byte,
                justification,
                ..
            },
            FixedUnparseValue::Str(s),
        ) => {
            encode_fixed_ascii_padded_with_policy(dst, s, pad_byte, justification, replace_invalid)
        }
        (
            FixedBinaryScalarCodec::BinaryBcdCalendar { calendar_id, .. },
            FixedUnparseValue::TreeCalendar(dv),
        ) => schema
            .calendar(calendar_id)
            .and_then(|c| c.bcd_layout.as_ref())
            .is_some_and(|layout| encode_bcd_layout(layout, dv, dst)),
        (
            FixedBinaryScalarCodec::BinaryBcdCalendar { calendar_id, .. },
            FixedUnparseValue::ArenaCalendar { value, slab },
        ) => schema
            .calendar(calendar_id)
            .and_then(|c| c.bcd_layout.as_ref())
            .is_some_and(|layout| encode_bcd_layout_arena(layout, &value, slab, dst)),
        _ => false,
    }
}

/// Writes one [`FixedUnparseValue`] directly to `writer` (unaligned, >256 B, or validated steps).
fn write_unbuffered_value<BS: ByteSink + ?Sized>(
    schema: &SemanticSchema,
    bit_order: BitOrder,
    codec: &FixedBinaryScalarCodec,
    val: FixedUnparseValue<'_>,
    writer: &mut BitWriter<BS>,
) -> DFDLResult<()> {
    match (*codec, val) {
        (
            FixedBinaryScalarCodec::Int {
                bits, byte_order, ..
            },
            FixedUnparseValue::Int(raw),
        ) => {
            let bits_usize = usize::from(bits);
            if bits_usize <= 8 {
                writer.write_bits(raw, bits_usize)
            } else {
                write_ordered_binary_int(
                    writer,
                    raw,
                    bits_usize,
                    needs_byte_swap_unparse(byte_order, bit_order),
                )
            }
        }
        (FixedBinaryScalarCodec::Float32 { byte_order }, FixedUnparseValue::Float(f)) => {
            let ordered =
                encode_ieee_float32_bits(f, needs_byte_swap_unparse(byte_order, bit_order));
            writer.write_bits(u64::from(ordered), 32)
        }
        (FixedBinaryScalarCodec::Float64 { byte_order }, FixedUnparseValue::Double(d)) => {
            let ordered =
                encode_ieee_float64_bits(d, needs_byte_swap_unparse(byte_order, bit_order));
            writer.write_bits(ordered, 64)
        }
        (
            FixedBinaryScalarCodec::Bool {
                bits,
                byte_order,
                true_rep,
                false_rep,
            },
            FixedUnparseValue::Bool(b),
        ) => {
            let bits_usize = usize::from(bits);
            let raw = encode_binary_boolean_bits(b, bits_usize, true_rep, false_rep);
            write_ordered_binary_int(
                writer,
                raw,
                bits_usize,
                needs_byte_swap_unparse(byte_order, bit_order),
            )
        }
        (
            FixedBinaryScalarCodec::FixedAsciiString {
                byte_len,
                replace_invalid,
                pad_byte,
                justification,
                ..
            },
            FixedUnparseValue::Str(s),
        ) => {
            let Ok(len) = usize::try_from(byte_len) else {
                return Err(DFDLError::limit_static(
                    dfdl_types::LimitKind::TunableLimit,
                    "Fixed ASCII field length exceeds addressable usize",
                ));
            };
            write_fixed_ascii_padded_to_writer(
                writer,
                s,
                len,
                pad_byte,
                justification,
                replace_invalid,
            )
        }
        (
            FixedBinaryScalarCodec::BinaryBcdCalendar {
                byte_len,
                calendar_id,
                ..
            },
            cal_val,
        ) => {
            let Ok(len) = usize::try_from(byte_len) else {
                return Err(DFDLError::limit_static(
                    dfdl_types::LimitKind::TunableLimit,
                    "BCD calendar field length exceeds addressable usize",
                ));
            };
            let Some(layout) = schema
                .calendar(calendar_id)
                .and_then(|c| c.bcd_layout.as_ref())
            else {
                return Err(DFDLError::unparse_static(
                    dfdl_types::UnparseKind::InvalidCalendarValue,
                    "Unparse Error: Missing BCD layout",
                ));
            };
            let mut stack = [0u8; 8];
            let Some(dst) = stack.get_mut(..len) else {
                return Err(DFDLError::unparse_static(
                    dfdl_types::UnparseKind::InvalidCalendarValue,
                    "Unparse Error: BCD length exceeds 8 bytes",
                ));
            };
            let ok = match cal_val {
                FixedUnparseValue::TreeCalendar(dv) => encode_bcd_layout(layout, dv, dst),
                FixedUnparseValue::ArenaCalendar { value, slab } => {
                    encode_bcd_layout_arena(layout, &value, slab, dst)
                }
                _ => false,
            };
            if !ok {
                return Err(DFDLError::unparse_static(
                    dfdl_types::UnparseKind::InvalidCalendarValue,
                    "Unparse Error: Invalid BCD calendar value",
                ));
            }
            writer.write_bytes(dst)
        }
        _ => Err(DFDLError::unparse_static(
            dfdl_types::UnparseKind::ConversionFailed,
            "Unparse Error: Fixed-binary value variant mismatch",
        )),
    }
}

/// Executes a [`FixedBinarySequencePlan`] from any [`FixedBinaryUnparseCursor`].
///
/// Returns `Ok(Some(count))` when committed, or `Ok(None)` in `Fallback` mode before mutating `writer`.
pub fn exec_fixed_binary_unparse<BS: ByteSink + ?Sized, C: FixedBinaryUnparseCursor>(
    schema: &SemanticSchema,
    writer: &mut BitWriter<BS>,
    fb: &FixedBinarySequencePlan,
    mode: FixedBinaryUnparseMode,
    validate: bool,
    cursor: &mut C,
) -> DFDLResult<Option<usize>> {
    match mode {
        FixedBinaryUnparseMode::Fallback => {
            if writer.bit_order() != fb.bit_order
                || !writer
                    .position()
                    .0
                    .is_multiple_of(fb.required_alignment_bits)
            {
                return Ok(None);
            }
            let total_bytes = fb.total_bits / 8;
            if fb.all_byte_aligned
                && writer.is_byte_aligned()
                && total_bytes > 0
                && total_bytes <= 256
            {
                let mut stack_buf = [0u8; 256];
                let mut off: usize = 0;
                let mut idx: usize = 0;
                for step in &fb.steps {
                    let occ_bytes = step.bits_per_occ / 8;
                    for _occ in 0..step.repeat_count {
                        let Some(val) = cursor.read_fallback_at(idx, step) else {
                            return Ok(None);
                        };
                        let Some(dst) = stack_buf.get_mut(off..off.saturating_add(occ_bytes))
                        else {
                            return Ok(None);
                        };
                        if !encode_aligned_value(
                            schema,
                            fb.bit_order,
                            step.bits_per_occ,
                            &step.codec,
                            val,
                            dst,
                        ) {
                            return Ok(None);
                        }
                        off = off.saturating_add(occ_bytes);
                        idx = idx.saturating_add(1);
                    }
                }
                if off == total_bytes {
                    writer.write_bytes(stack_buf.get(..total_bytes).unwrap_or(&[]))?;
                    return Ok(Some(idx));
                }
            }

            // Two-pass zero-mutation fallback for unaligned or >256-byte sequences.
            let mut scan_idx: usize = 0;
            for step in &fb.steps {
                for _occ in 0..step.repeat_count {
                    if cursor.read_fallback_at(scan_idx, step).is_none() {
                        return Ok(None);
                    }
                    scan_idx = scan_idx.saturating_add(1);
                }
            }
            let mut write_idx: usize = 0;
            for step in &fb.steps {
                for _occ in 0..step.repeat_count {
                    let Some(val) = cursor.read_fallback_at(write_idx, step) else {
                        return Err(DFDLError::internal_invariant_static(
                            "Fixed-binary sequence child disappeared after pre-scan",
                        ));
                    };
                    write_unbuffered_value(schema, fb.bit_order, &step.codec, val, writer)?;
                    write_idx = write_idx.saturating_add(1);
                }
            }
            Ok(Some(scan_idx))
        }
        FixedBinaryUnparseMode::Strict => {
            if !writer
                .position()
                .0
                .is_multiple_of(fb.required_alignment_bits)
            {
                return Err(DFDLError::internal_invariant_static(
                    "Fused fixed-binary sequence unparser entered at misaligned bit position",
                ));
            }
            if writer.bit_order() != fb.bit_order {
                let pos = writer.position().0;
                crate::shared::framing::ensure_bit_order_at(writer, pos, fb.bit_order)?;
            }
            let mut count: usize = 0;
            if fb.all_byte_aligned && writer.is_byte_aligned() && !validate {
                let mut stack_buf = [0u8; 256];
                let mut off: usize = 0;
                for step in &fb.steps {
                    let occ_bytes = step.bits_per_occ / 8;
                    if occ_bytes > stack_buf.len() {
                        if off > 0 {
                            writer.write_bytes(stack_buf.get(..off).unwrap_or(&[]))?;
                            off = 0;
                        }
                        for _occ in 0..step.repeat_count {
                            cursor.take_strict_next(&step.name, &step.codec)?;
                            let val = cursor.current_strict().ok_or_else(|| {
                                DFDLError::unparse_static(
                                    dfdl_types::UnparseKind::ConversionFailed,
                                    "Unparse Error: Missing fixed-binary scalar value",
                                )
                            })?;
                            write_unbuffered_value(schema, fb.bit_order, &step.codec, val, writer)?;
                            count = count.saturating_add(1);
                        }
                        continue;
                    }
                    for _occ in 0..step.repeat_count {
                        cursor.take_strict_next(&step.name, &step.codec)?;
                        let val = cursor.current_strict().ok_or_else(|| {
                            DFDLError::unparse_static(
                                dfdl_types::UnparseKind::ConversionFailed,
                                "Unparse Error: Missing fixed-binary scalar value",
                            )
                        })?;
                        if off.saturating_add(occ_bytes) > stack_buf.len() {
                            writer.write_bytes(stack_buf.get(..off).unwrap_or(&[]))?;
                            off = 0;
                        }
                        let Some(dst) = stack_buf.get_mut(off..off.saturating_add(occ_bytes))
                        else {
                            return Err(DFDLError::internal_invariant_static(
                                "Stack staging slice overflow",
                            ));
                        };
                        if !encode_aligned_value(
                            schema,
                            fb.bit_order,
                            step.bits_per_occ,
                            &step.codec,
                            val,
                            dst,
                        ) {
                            return Err(DFDLError::unparse(
                                dfdl_types::UnparseKind::General,
                                &alloc::format!(
                                    "Unparse Error: Failed to encode fixed-binary field '{}'",
                                    step.name.local_name
                                ),
                            ));
                        }
                        off = off.saturating_add(occ_bytes);
                        count = count.saturating_add(1);
                    }
                }
                if off > 0 {
                    writer.write_bytes(stack_buf.get(..off).unwrap_or(&[]))?;
                }
                return Ok(Some(count));
            }

            for step in &fb.steps {
                let step_term = if validate && step.has_facets {
                    schema.semantic_term(step.term_id)
                } else {
                    None
                };
                for _occ in 0..step.repeat_count {
                    cursor.take_strict_next(&step.name, &step.codec)?;
                    cursor.validate_current(schema, step_term)?;
                    let val = cursor.current_strict().ok_or_else(|| {
                        DFDLError::unparse_static(
                            dfdl_types::UnparseKind::ConversionFailed,
                            "Unparse Error: Missing fixed-binary scalar value",
                        )
                    })?;
                    write_unbuffered_value(schema, fb.bit_order, &step.codec, val, writer)?;
                    count = count.saturating_add(1);
                }
            }
            Ok(Some(count))
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn test_fixed_binary_int_bounds_helpers() {
        assert!(!signed_int_fits_bits(0, 0));
        assert!(signed_int_fits_bits(-8, 4));
        assert!(signed_int_fits_bits(7, 4));
        assert!(!signed_int_fits_bits(-9, 4));
        assert!(!signed_int_fits_bits(8, 4));
        assert!(signed_int_fits_bits(i128::from(i64::MIN), 64));

        assert!(!unsigned_int_fits_bits(0, 0));
        assert!(unsigned_int_fits_bits(15, 4));
        assert!(!unsigned_int_fits_bits(16, 4));
        assert!(unsigned_int_fits_bits(u64::MAX, 64));
    }

    #[test]
    fn test_write_fixed_ascii_padded_to_writer() {
        let mut w = BitWriter::new(
            dfdl_io::VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        write_fixed_ascii_padded_to_writer(
            &mut w,
            "AB",
            4,
            Some(b' '),
            TextJustification::Left,
            false,
        )
        .unwrap();
        assert_eq!(w.into_sink().into_vec(), b"AB  ");
    }
}
