//! Authoritative low-level binary scalar decoding and encoding primitives shared across
//! general execution (`parser::binary`, `unparser::element::binary`), specialized
//! fixed-binary sequence execution (`W03` in `parser::groups::sequence`), and unparsing.
//!
//! # Architecture Role
//!
//! Centralizes bit/byte-order reconciliation, two's-complement sign extension, IEEE-754
//! floating-point bit reordering, binary boolean representation validation and mapping,
//! fixed-width ASCII trimming and padding, byte-aligned integer fast paths, and strict
//! packed BCD calendar codecs. Sharing these helpers guarantees identical wire semantics
//! across general element parsing/unparsing and specialized fast paths.
//!
//! # Key Invariants
//!
//! - **Bit/Byte Order Interaction**: Under `BitOrder::LeastSignificantBitFirst`,
//!   `BitReader::read_bits` and `BitWriter::write_bits` already assemble and emit multi-byte
//!   values in little-endian bit and byte significance. Callers normalize via
//!   `effective_int_byte_order_parse` and `needs_byte_swap_unparse` to prevent double-swapping.
//! - **Aligned Slice Fast Paths**: `decode_aligned_int_slice`, `decode_aligned_raw_u64`, and
//!   `encode_aligned_int_slice` operate strictly on byte-aligned `1`, `2`, `4`, or `8`-byte
//!   slices under `BitOrder::MostSignificantBitFirst`.
//! - **Strict BCD Contract**: `decode_bcd_layout_strict` emits `DFDLErrorKind::Parse` directly
//!   on invalid BCD nibbles or out-of-range calendar components, whereas `encode_bcd_layout`
//!   returns `false` on non-canonical values (time zones, fractional seconds, `24:00:00`) so
//!   callers fall back to general calendar formatting or error reporting.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (Encoding and `encodingErrorPolicy`)
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:byteOrder`)
//! - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (`dfdl:bitOrder`)
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Simple Type Padding and Justification)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Number Properties)
//! - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary Float Properties)
//! - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary Boolean Properties)
//! - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) (Calendar Pattern Syntax)
//! - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Binary Calendar Properties)

extern crate alloc;
use alloc::string::String;

use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_infoset::{
    ArenaValue, BinaryDate, BinaryDateTime, BinaryTime, CalendarDate, CalendarDateTime,
    CalendarTime, DfdlSimpleType, DfdlValue,
};
use dfdl_sir::types::{BinaryBooleanRep, TextJustification};
use dfdl_types::error::{DFDLError, DFDLResult};

/// Returns the effective byte order for decoding a binary scalar given the active bitstream `bit_order`.
///
/// Under `BitOrder::LeastSignificantBitFirst`, `BitReader::read_bits` already assembles multi-byte
/// values in little-endian bit and byte significance, so treating `ByteOrder::LittleEndian` as
/// `ByteOrder::BigEndian` here avoids reversing the bytes a second time.
///
/// # Arguments
///
/// - `byte_order`: Schema-resolved `dfdl:byteOrder` for the scalar element.
/// - `bit_order`: Active bitstream `dfdl:bitOrder` at the point the scalar is read.
///
/// # Returns
///
/// The `ByteOrder` that post-read byte reordering helpers should apply to the `u64` returned
/// by `BitReader::read_bits`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:byteOrder`)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (`dfdl:bitOrder`)
#[inline]
#[must_use]
pub const fn effective_int_byte_order_parse(
    byte_order: ByteOrder,
    bit_order: BitOrder,
) -> ByteOrder {
    // LSBF `BitReader::read_bits` already delivers little-endian bytes in host significance,
    // so suppress a second swap by returning `BigEndian` when both LE and LSBF are active.
    if matches!(byte_order, ByteOrder::LittleEndian)
        && matches!(bit_order, BitOrder::LeastSignificantBitFirst)
    {
        ByteOrder::BigEndian
    } else {
        // Under MSBF (either endianness) or LSBF + BigEndian, preserve the declared byte order.
        byte_order
    }
}

/// Returns `true` when unparsing a binary scalar requires explicit byte-swapping before `BitWriter::write_bits`.
///
/// `BitWriter::write_bits` emits bits from MSB to LSB under `BitOrder::MostSignificantBitFirst`
/// and from LSB to MSB under `BitOrder::LeastSignificantBitFirst`. Consequently, only
/// `ByteOrder::LittleEndian` combined with `BitOrder::MostSignificantBitFirst` needs explicit
/// byte reversal prior to writing.
///
/// # Arguments
///
/// - `byte_order`: Schema-resolved `dfdl:byteOrder` for the scalar element.
/// - `bit_order`: Active bitstream `dfdl:bitOrder` at the point the scalar is written.
///
/// # Returns
///
/// `true` if multi-byte values must be byte-swapped before `BitWriter::write_bits`; `false` otherwise.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:byteOrder`)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (`dfdl:bitOrder`)
#[inline]
#[must_use]
pub const fn needs_byte_swap_unparse(byte_order: ByteOrder, bit_order: BitOrder) -> bool {
    // Only MSBF + LittleEndian needs pre-write byte reversal; LSBF handles LE natively.
    matches!(byte_order, ByteOrder::LittleEndian)
        && matches!(bit_order, BitOrder::MostSignificantBitFirst)
}

/// Sign-extends the low `bits` of `val` into a two's-complement `i64`.
///
/// Fields with `bits <= 1` have no separate sign-extended magnitude (1-bit signed values are
/// cast directly), and fields with `bits >= 64` already occupy the full `i64` width.
///
/// # Arguments
///
/// - `val`: Right-aligned unsigned bit pattern read from the bitstream (only low `bits` are significant).
/// - `bits`: Logical bit width of the signed binary integer (`1..=64`).
///
/// # Returns
///
/// Sign-extended `i64` value in two's-complement representation.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (`binaryNumberRep="binary"`)
#[inline]
#[must_use]
pub fn sign_extend(val: u64, bits: usize) -> i64 {
    // 0-bit, 1-bit, and >= 64-bit values require no upper sign-bit replication.
    if bits <= 1 || bits >= 64 {
        val as i64
    } else {
        // Locate the most-significant bit of the `bits`-wide field (`2 <= bits <= 63`).
        let mask = 1u64 << bits.saturating_sub(1);
        if (val & mask) != 0 {
            // Negative value: fill all bits at positions `[bits..64]` with 1s.
            (val | (!0u64 << bits)) as i64
        } else {
            // Non-negative value: upper bits are already zeroed.
            val as i64
        }
    }
}

/// Reorders and widens or truncates raw bits read from `BitReader` into a typed `DfdlValue`.
///
/// Handles standard two's-complement signed and unsigned binary integer XSD simple types
/// (`xs:byte`, `xs:short`, `xs:int`, `xs:long`, and their `xs:unsigned*` counterparts).
///
/// # Arguments
///
/// - `raw_u64`: Raw bit pattern returned by `BitReader::read_bits(bits)`, right-aligned in `u64`.
/// - `simple_type`: Target XSD integer `DfdlSimpleType`; unrecognized types default to `UnsignedByte`.
/// - `bits`: Field width in bits (`1..=64`).
/// - `int_byte_order`: Effective byte order normalized via `effective_int_byte_order_parse`.
///
/// # Returns
///
/// Typed integer `DfdlValue` with sign extension applied for signed types and zero-extension
/// / width truncation applied for unsigned types.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:byteOrder`)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (`binaryNumberRep="binary"`)
#[inline]
#[must_use]
pub fn decode_binary_standard_int_bits(
    raw_u64: u64,
    simple_type: DfdlSimpleType,
    bits: usize,
    int_byte_order: ByteOrder,
) -> DfdlValue {
    // 8-bit byte types have a single octet at natural width and never require byte swapping.
    let single_byte_natural = matches!(
        simple_type,
        DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte
    );
    // Single-byte types and sub-byte widths (`<= 8` bits) bypass `order_integer_bytes`.
    let ordered = if single_byte_natural || bits <= 8 {
        raw_u64
    } else {
        // Reorder multi-byte (and non-byte-multiple LE) bit patterns into host significance.
        dfdl_core::util::order_integer_bytes(raw_u64, bits, int_byte_order)
    };
    // Materialize the typed infoset scalar, sign-extending signed types from `bits`.
    match simple_type {
        DfdlSimpleType::Int => DfdlValue::Int(sign_extend(ordered, bits) as i32),
        DfdlSimpleType::Long => DfdlValue::Long(sign_extend(ordered, bits)),
        DfdlSimpleType::Short => DfdlValue::Short(sign_extend(ordered, bits) as i16),
        DfdlSimpleType::Byte => DfdlValue::Byte(sign_extend(ordered, bits) as i8),
        DfdlSimpleType::UnsignedInt => DfdlValue::UnsignedInt(ordered as u32),
        DfdlSimpleType::UnsignedLong => DfdlValue::UnsignedLong(ordered),
        DfdlSimpleType::UnsignedShort => DfdlValue::UnsignedShort(ordered as u16),
        // Fallback covers `DfdlSimpleType::UnsignedByte` and any unexpected simple type.
        _ => DfdlValue::UnsignedByte(ordered as u8),
    }
}

/// Extracts the raw `u64` bit pattern from an integer `DfdlValue` for binary encoding.
///
/// Signed narrow variants (`Byte`, `Short`, `Int`) are cast to their equal-width unsigned type
/// before widening to `u64` so that negative values keep zeroed upper bits rather than being
/// sign-extended across unused `u64` bit positions.
///
/// # Arguments
///
/// - `val`: Infoset `DfdlValue` to inspect.
///
/// # Returns
///
/// `Some(raw_u64)` for the 8 fixed-width binary integer variants; `None` for non-integer variants.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (`binaryNumberRep="binary"`)
#[inline]
#[must_use]
pub fn extract_binary_int_raw_u64(val: &DfdlValue) -> Option<u64> {
    match val {
        // Cast narrow signed integers to equal-width unsigned first to avoid upper sign-bit bleed.
        DfdlValue::Byte(v) => Some(u64::from(*v as u8)),
        DfdlValue::Short(v) => Some(u64::from(*v as u16)),
        DfdlValue::Int(v) => Some(u64::from(*v as u32)),
        DfdlValue::Long(v) => Some(*v as u64),
        // Unsigned variants widen directly with zero-fill.
        DfdlValue::UnsignedByte(v) => Some(u64::from(*v)),
        DfdlValue::UnsignedShort(v) => Some(u64::from(*v)),
        DfdlValue::UnsignedInt(v) => Some(u64::from(*v)),
        DfdlValue::UnsignedLong(v) => Some(*v),
        // Reject non-integer `DfdlValue` variants (decimals, bigints, strings, floats, calendars).
        _ => None,
    }
}

/// Reorders raw 32-bit IEEE-754 single-precision float bits read from `BitReader`.
///
/// # Arguments
///
/// - `raw_u32`: 32-bit IEEE-754 bit pattern assembled by `BitReader::read_bits(32)`.
/// - `int_byte_order`: Effective byte order normalized via `effective_int_byte_order_parse`.
///
/// # Returns
///
/// Host-endian `u32` suitable for `f32::from_bits`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (`binaryFloatRep="ieee"`)
#[inline]
#[must_use]
pub const fn reorder_float32_bits_parse(raw_u32: u32, int_byte_order: ByteOrder) -> u32 {
    match int_byte_order {
        // Big-endian bits already match IEEE-754 MSB-to-LSB layout.
        ByteOrder::BigEndian => raw_u32,
        // Little-endian wire order reverses the 4 octets.
        ByteOrder::LittleEndian => raw_u32.swap_bytes(),
    }
}

/// Reorders raw 64-bit IEEE-754 double-precision float bits read from `BitReader`.
///
/// # Arguments
///
/// - `raw_u64`: 64-bit IEEE-754 bit pattern assembled by `BitReader::read_bits(64)`.
/// - `int_byte_order`: Effective byte order normalized via `effective_int_byte_order_parse`.
///
/// # Returns
///
/// Host-endian `u64` suitable for `f64::from_bits`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (`binaryFloatRep="ieee"`)
#[inline]
#[must_use]
pub const fn reorder_float64_bits_parse(raw_u64: u64, int_byte_order: ByteOrder) -> u64 {
    match int_byte_order {
        // Big-endian bits already match IEEE-754 MSB-to-LSB layout.
        ByteOrder::BigEndian => raw_u64,
        // Little-endian wire order reverses the 8 octets.
        ByteOrder::LittleEndian => raw_u64.swap_bytes(),
    }
}

/// Encodes a 32-bit IEEE-754 float into wire bits, byte-swapping when `needs_byte_swap` is `true`.
///
/// # Arguments
///
/// - `f`: Native `f32` scalar value from the infoset.
/// - `needs_byte_swap`: Result of `needs_byte_swap_unparse(byte_order, bit_order)`.
///
/// # Returns
///
/// 32-bit raw pattern ready for `BitWriter::write_bits(bits, 32)`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (`binaryFloatRep="ieee"`)
#[inline]
#[must_use]
pub const fn encode_ieee_float32_bits(f: f32, needs_byte_swap: bool) -> u32 {
    let raw = f.to_bits();
    // Reverse octets only for MSBF + LittleEndian; LSBF swaps during bit emission.
    if needs_byte_swap {
        raw.swap_bytes()
    } else {
        raw
    }
}

/// Encodes a 64-bit IEEE-754 double into wire bits, byte-swapping when `needs_byte_swap` is `true`.
///
/// # Arguments
///
/// - `d`: Native `f64` scalar value from the infoset.
/// - `needs_byte_swap`: Result of `needs_byte_swap_unparse(byte_order, bit_order)`.
///
/// # Returns
///
/// 64-bit raw pattern ready for `BitWriter::write_bits(bits, 64)`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (`binaryFloatRep="ieee"`)
#[inline]
#[must_use]
pub const fn encode_ieee_float64_bits(d: f64, needs_byte_swap: bool) -> u64 {
    let raw = d.to_bits();
    // Reverse octets only for MSBF + LittleEndian; LSBF swaps during bit emission.
    if needs_byte_swap {
        raw.swap_bytes()
    } else {
        raw
    }
}

/// Validates and extracts an optional binary boolean representation constrained to `bits`.
///
/// Used for both `dfdl:binaryBooleanTrueRep` and `dfdl:binaryBooleanFalseRep`. Per DFDL 1.0,
/// explicit boolean representations must be non-negative integers fitting within `u32::MAX`
/// and representable in the element's `bits`-wide unsigned binary field.
///
/// # Arguments
///
/// - `rep`: Schema-resolved `BinaryBooleanRep` (either a specific integer or unspecified/default).
/// - `bits`: Bit width of the binary `xs:boolean` element (`1..=32` or `64`).
///
/// # Returns
///
/// `Ok(Some(v))` when `rep` is `BinaryBooleanRep::Value(v)` and fits in `bits`, or `Ok(None)`
/// when `rep` is unspecified/empty.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` when `v < 0`, `v > u32::MAX`, or `bits < 32` and
/// `v >= 2^bits`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (`binaryBooleanTrueRep` and `binaryBooleanFalseRep`)
#[inline]
pub fn validate_binary_boolean_rep(rep: BinaryBooleanRep, bits: usize) -> DFDLResult<Option<u64>> {
    // Non-value representations (unspecified) defer to complementary or non-zero defaults.
    let BinaryBooleanRep::Value(v) = rep else {
        return Ok(None);
    };
    // Enforce DFDL unsigned 32-bit bound and exact bit-width fit when `bits < 32`.
    if v < 0 || v > i64::from(u32::MAX) || (bits < 32 && (v as u64) >= (1u64 << bits)) {
        return Err(DFDLError::sde(
            dfdl_types::SdeKind::InvalidPropertyValue,
            &alloc::format!(
                "Schema Definition Error: binary boolean representation {} cannot fit in {} bit(s)",
                v,
                bits
            ),
        ));
    }
    Ok(Some(v as u64))
}

pub use dfdl_core::util::decode_binary_boolean_bits;

/// Encodes a boolean into raw, unswapped unsigned integer wire bits for `true_rep`/`false_rep`.
///
/// When one representation is omitted during unparsing, DFDL derives a distinct complementary
/// bit pattern within the `bits`-wide mask:
/// - `true` without `true_rep`: `(!false_rep) & mask`, or `1 & mask` if `false_rep` is also `None`.
/// - `false` without `false_rep`: `mask` (all ones) if `true_rep` is `Some(0)`, otherwise `0`.
///
/// # Arguments
///
/// - `b`: Boolean value from the infoset.
/// - `bits`: Logical bit width of the binary `xs:boolean` element (`1..=64`).
/// - `true_rep`: Optional validated `dfdl:binaryBooleanTrueRep` value.
/// - `false_rep`: Optional validated `dfdl:binaryBooleanFalseRep` value.
///
/// # Returns
///
/// Unswapped `u64` integer value whose low `bits` encode `b`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary Boolean Properties)
#[inline]
#[must_use]
pub const fn encode_binary_boolean_bits(
    b: bool,
    bits: usize,
    true_rep: Option<u64>,
    false_rep: Option<u64>,
) -> u64 {
    // Build a `bits`-wide mask without shifting by >= 64 bits.
    let mask = if bits >= 64 {
        u64::MAX
    } else {
        (1u64 << bits).wrapping_sub(1)
    };
    if b {
        if let Some(t) = true_rep {
            // Explicit true representation takes precedence.
            t
        } else {
            // Synthesize a distinct true pattern when `true_rep` is unspecified.
            match false_rep {
                Some(f) => (!f) & mask,
                None => 1 & mask,
            }
        }
    } else if let Some(f) = false_rep {
        // Explicit false representation takes precedence.
        f
    } else {
        // Avoid colliding with `true_rep = 0` by using all-ones `mask` for false.
        match true_rep {
            Some(0) => mask,
            _ => 0,
        }
    }
}

/// Decodes fixed-width ASCII bytes strictly (`replace_invalid = false`) or with Unicode replacement (`true`).
///
/// Fast-paths pure 7-bit ASCII slices via `bytes.is_ascii()` before invoking the general
/// text decoder when invalid high-bit bytes (`>= 0x80`) appear under replacement policy.
///
/// # Arguments
///
/// - `bytes`: Raw wire bytes of the fixed-length ASCII string field.
/// - `replace_invalid`: `true` under `dfdl:encodingErrorPolicy="replace"` (substitutes U+FFFD);
///   `false` under `dfdl:encodingErrorPolicy="error"`.
///
/// # Returns
///
/// Decoded UTF-8 `String` (containing only ASCII characters or U+FFFD replacements).
///
/// # Errors
///
/// Returns `DFDLErrorKind::Parse` when a non-ASCII byte is encountered with `replace_invalid = false`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (`dfdl:encoding` and `dfdl:encodingErrorPolicy`)
#[inline]
pub fn decode_fixed_ascii_bytes(bytes: &[u8], replace_invalid: bool) -> DFDLResult<String> {
    if bytes.is_ascii() {
        // Pure 7-bit ASCII is valid UTF-8 by construction; copy into an owned String.
        core::str::from_utf8(bytes).map(String::from).map_err(|_| {
            DFDLError::parse_static(
                dfdl_types::ParseKind::EncodingError,
                "Parse Error: Invalid ASCII byte sequence",
            )
        })
    } else if replace_invalid {
        // Delegate to `EncodingKind::Ascii` decoder so each invalid byte (>= 0x80) becomes U+FFFD.
        dfdl_core::encoding::decode_text_bytes(bytes, dfdl_core::encoding::EncodingKind::Ascii)
    } else {
        // Strict encoding error policy rejects any non-ASCII byte.
        Err(DFDLError::parse_static(
            dfdl_types::ParseKind::EncodingError,
            "Parse Error: Non-ASCII byte encountered under encodingErrorPolicy='error'",
        ))
    }
}

/// Strips directional single-byte padding (`trim_pad_byte`) from a fixed-width ASCII slice.
///
/// # Arguments
///
/// - `bytes`: Raw fixed-width wire byte slice.
/// - `trim_pad_byte`: Optional single-byte pad character (`dfdl:textStringPadCharacter`); `None` disables trimming.
/// - `justification`: Element's `dfdl:textStringJustification` determining which edge(s) are trimmed.
///
/// # Returns
///
/// Borrowed subslice of `bytes` with padding stripped.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (`textTrimKind`, `textStringJustification`, `textStringPadCharacter`)
#[inline]
pub fn trim_fixed_ascii_slice(
    bytes: &[u8],
    trim_pad_byte: Option<u8>,
    justification: TextJustification,
) -> &[u8] {
    let Some(pad) = trim_pad_byte else {
        // No pad byte configured; preserve full slice untouched.
        return bytes;
    };
    let mut s = bytes;
    match justification {
        // Left-justified values are padded on the right; trim trailing pad bytes.
        TextJustification::Left => {
            while let Some((&last, rest)) = s.split_last() {
                if last == pad {
                    s = rest;
                } else {
                    break;
                }
            }
        }
        // Right-justified values are padded on the left; trim leading pad bytes.
        TextJustification::Right => {
            while let Some((&first, rest)) = s.split_first() {
                if first == pad {
                    s = rest;
                } else {
                    break;
                }
            }
        }
        // Center-justified values may carry padding on both ends; trim left then right.
        TextJustification::Center => {
            while let Some((&first, rest)) = s.split_first() {
                if first == pad {
                    s = rest;
                } else {
                    break;
                }
            }
            while let Some((&last, rest)) = s.split_last() {
                if last == pad {
                    s = rest;
                } else {
                    break;
                }
            }
        }
        // Justification `None` forbids directional pad stripping.
        TextJustification::None => {}
    }
    s
}

/// Decodes fixed-width ASCII bytes after stripping directional single-byte padding (`trim_pad_byte`).
///
/// Trimming direction follows `justification` per DFDL string trimming rules:
/// - `TextJustification::Left`: strips trailing `pad` bytes from the right.
/// - `TextJustification::Right`: strips leading `pad` bytes from the left.
/// - `TextJustification::Center`: strips both leading and trailing `pad` bytes.
/// - `TextJustification::None`: preserves all bytes untouched.
///
/// # Arguments
///
/// - `bytes`: Raw fixed-width wire byte slice.
/// - `replace_invalid`: Passed through to `decode_fixed_ascii_bytes` after trimming.
/// - `trim_pad_byte`: Optional single-byte pad character (`dfdl:textStringPadCharacter`); `None` disables trimming.
/// - `justification`: Element's `dfdl:textStringJustification` determining which edge(s) are trimmed.
///
/// # Returns
///
/// Decoded and trimmed `String`.
///
/// # Errors
///
/// Propagates `DFDLErrorKind::Parse` from `decode_fixed_ascii_bytes` if non-ASCII bytes remain
/// when `replace_invalid` is `false`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (`dfdl:encodingErrorPolicy`)
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (`textTrimKind`, `textStringJustification`, `textStringPadCharacter`)
#[inline]
pub fn decode_fixed_ascii_bytes_trimmed(
    bytes: &[u8],
    replace_invalid: bool,
    trim_pad_byte: Option<u8>,
    justification: TextJustification,
) -> DFDLResult<String> {
    let trimmed = trim_fixed_ascii_slice(bytes, trim_pad_byte, justification);
    decode_fixed_ascii_bytes(trimmed, replace_invalid)
}

/// Encodes an ASCII string into a fixed-length `dst` buffer, applying `pad_byte` per `justification`.
///
/// When `s.len() < dst.len()` and `justification` is `Center`, odd excess padding places the
/// extra pad byte on the left (`pad_count.div_ceil(2)`), matching DFDL center-padding semantics.
///
/// # Arguments
///
/// - `dst`: Fixed-width destination byte buffer whose length is the element's wire byte length.
/// - `s`: Infoset string value to encode.
/// - `pad_byte`: Optional single-byte pad character; required whenever `s.len() < dst.len()`.
/// - `justification`: Element's `dfdl:textStringJustification`.
///
/// # Returns
///
/// `true` if `s` was encoded into `dst`; `false` if `s` contains non-ASCII characters, exceeds
/// `dst.len()`, lacks a `pad_byte` when shorter, or uses `TextJustification::None` when shorter
/// (signaling callers to fall back to general string unparsing / error reporting).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (`textPadKind`, `textStringJustification`, `textStringPadCharacter`)
#[inline]
pub fn encode_fixed_ascii_padded(
    dst: &mut [u8],
    s: &str,
    pad_byte: Option<u8>,
    justification: TextJustification,
) -> bool {
    // Fast path handles pure 7-bit ASCII only; non-ASCII falls back to general text encoder.
    if !s.is_ascii() {
        return false;
    }
    let src = s.as_bytes();
    // Exact width match requires no padding regardless of justification or `pad_byte`.
    if src.len() == dst.len() {
        dst.copy_from_slice(src);
        return true;
    }
    // Reject strings longer than `dst.len()` so truncation/error policy runs in general path.
    let Some(pad_count) = dst.len().checked_sub(src.len()) else {
        return false;
    };
    // Padding is mandatory when `src.len() < dst.len()`; bail out if no pad byte is available.
    let Some(pad) = pad_byte else {
        return false;
    };
    // Compute the 0-based start byte offset inside `dst` for the payload slice.
    let start = match justification {
        TextJustification::Left => 0,
        TextJustification::Right => pad_count,
        TextJustification::Center => pad_count.div_ceil(2),
        TextJustification::None => return false,
    };
    // Pre-fill the entire destination with `pad`, then overwrite the payload window `[start..end]`.
    dst.fill(pad);
    let end = start.saturating_add(src.len());
    if let Some(target) = dst.get_mut(start..end) {
        target.copy_from_slice(src);
        true
    } else {
        false
    }
}

/// Encodes and optionally pads a fixed-width ASCII string into `dst`, honoring
/// `dfdl:encodingErrorPolicy` (`replace_invalid = true` substitutes non-ASCII scalars with `b'?'`,
/// matching `dfdl-encodings::ascii` and Apache Daffodil).
///
/// Pure 7-bit ASCII inputs delegate straight to [`encode_fixed_ascii_padded`] with zero extra
/// work. When `replace_invalid` is `false`, non-ASCII strings return `false`.
///
/// # Arguments
///
/// - `dst`: Exact-width target byte slice.
/// - `s`: UTF-8 string value to encode.
/// - `pad_byte`: Optional single-byte ASCII pad character (`None` disables padding).
/// - `justification`: Alignment side (`Left`, `Right`, `Center`, or `None`).
/// - `replace_invalid`: `true` for `encodingErrorPolicy="replace"`, `false` for `"error"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`encodingErrorPolicy`)
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (`textPadKind`, `textStringJustification`)
#[inline]
pub fn encode_fixed_ascii_padded_with_policy(
    dst: &mut [u8],
    s: &str,
    pad_byte: Option<u8>,
    justification: TextJustification,
    replace_invalid: bool,
) -> bool {
    if s.is_ascii() {
        return encode_fixed_ascii_padded(dst, s, pad_byte, justification);
    }
    if !replace_invalid {
        return false;
    }
    let char_len = s.chars().count();
    let Some(pad_count) = dst.len().checked_sub(char_len) else {
        return false;
    };
    let start = if pad_count == 0 {
        0
    } else {
        let Some(pad) = pad_byte else {
            return false;
        };
        let off = match justification {
            TextJustification::Left => 0,
            TextJustification::Right => pad_count,
            TextJustification::Center => pad_count.div_ceil(2),
            TextJustification::None => return false,
        };
        dst.fill(pad);
        off
    };
    let end = start.saturating_add(char_len);
    let Some(target) = dst.get_mut(start..end) else {
        return false;
    };
    for (out, ch) in target.iter_mut().zip(s.chars()) {
        *out = if ch.is_ascii() { ch as u8 } else { b'?' };
    }
    true
}

/// Decodes a byte-aligned `1`, `2`, `4`, or `8`-byte binary integer slice under MSB-first `bit_order`
/// directly into an inline [`ArenaValue`] without constructing an intermediate [`DfdlValue`].
///
/// Bypasses `BitReader` bit-buffering overhead for fixed-binary sequences when the cursor is
/// byte-aligned and the field width is a native power-of-two byte size.
///
/// # Arguments
///
/// - `bytes`: Exact slice of `1`, `2`, `4`, or `8` aligned wire bytes.
/// - `simple_type`: Target XSD integer `DfdlSimpleType`.
/// - `byte_order`: Schema `dfdl:byteOrder` (`BigEndian` or `LittleEndian`).
///
/// # Returns
///
/// `Some(ArenaValue)` for `1`, `2`, `4`, or `8`-byte slices; `None` for any other slice length
/// (e.g., `3`, `5`, `6`, `7` bytes or empty slices).
///
/// # Normative References
///
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:byteOrder`)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (`binaryNumberRep="binary"`)
#[inline]
#[must_use]
pub fn decode_aligned_int_arena(
    bytes: &[u8],
    simple_type: DfdlSimpleType,
    byte_order: ByteOrder,
) -> Option<ArenaValue> {
    // Decode 1/2/4/8-byte slices via native endian conversions into a sign-extended `i64`.
    let raw_signed: i64 = match (bytes, byte_order) {
        // 1-byte scalars are endian-invariant and return directly without masking.
        ([b0], _) => {
            let v = *b0;
            return Some(match simple_type {
                DfdlSimpleType::Byte => ArenaValue::Byte(v as i8),
                DfdlSimpleType::Short => ArenaValue::Short(i16::from(v as i8)),
                DfdlSimpleType::Int => ArenaValue::Int(i32::from(v as i8)),
                DfdlSimpleType::Long => ArenaValue::Long(i64::from(v as i8)),
                DfdlSimpleType::UnsignedByte => ArenaValue::UnsignedByte(v),
                DfdlSimpleType::UnsignedShort => ArenaValue::UnsignedShort(u16::from(v)),
                DfdlSimpleType::UnsignedInt => ArenaValue::UnsignedInt(u32::from(v)),
                _ => ArenaValue::UnsignedLong(u64::from(v)),
            });
        }
        (&[b0, b1], ByteOrder::BigEndian) => i64::from(i16::from_be_bytes([b0, b1])),
        (&[b0, b1], ByteOrder::LittleEndian) => i64::from(i16::from_le_bytes([b0, b1])),
        (&[b0, b1, b2, b3], ByteOrder::BigEndian) => {
            i64::from(i32::from_be_bytes([b0, b1, b2, b3]))
        }
        (&[b0, b1, b2, b3], ByteOrder::LittleEndian) => {
            i64::from(i32::from_le_bytes([b0, b1, b2, b3]))
        }
        (&[b0, b1, b2, b3, b4, b5, b6, b7], ByteOrder::BigEndian) => {
            i64::from_be_bytes([b0, b1, b2, b3, b4, b5, b6, b7])
        }
        (&[b0, b1, b2, b3, b4, b5, b6, b7], ByteOrder::LittleEndian) => {
            i64::from_le_bytes([b0, b1, b2, b3, b4, b5, b6, b7])
        }
        // Non-power-of-two byte widths (3, 5, 6, 7) are handled by the general bitstream path.
        _ => return None,
    };
    // Mask off sign-extension bits from `raw_signed` when producing unsigned `ArenaValue` variants
    // (especially when widening a 2-byte or 4-byte negative bit pattern into `UnsignedLong`).
    let mask_unsigned: u64 = match bytes.len() {
        2 => (raw_signed as u16) as u64,
        4 => (raw_signed as u32) as u64,
        _ => raw_signed as u64,
    };
    Some(match simple_type {
        DfdlSimpleType::Byte => ArenaValue::Byte(raw_signed as i8),
        DfdlSimpleType::Short => ArenaValue::Short(raw_signed as i16),
        DfdlSimpleType::Int => ArenaValue::Int(raw_signed as i32),
        DfdlSimpleType::Long => ArenaValue::Long(raw_signed),
        DfdlSimpleType::UnsignedByte => ArenaValue::UnsignedByte(mask_unsigned as u8),
        DfdlSimpleType::UnsignedShort => ArenaValue::UnsignedShort(mask_unsigned as u16),
        DfdlSimpleType::UnsignedInt => ArenaValue::UnsignedInt(mask_unsigned as u32),
        _ => ArenaValue::UnsignedLong(mask_unsigned),
    })
}

/// Decodes a byte-aligned `1`, `2`, `4`, or `8`-byte binary integer slice under MSB-first `bit_order`.
///
/// Bypasses `BitReader` bit-buffering overhead for fixed-binary sequences when the cursor is
/// byte-aligned and the field width is a native power-of-two byte size.
///
/// # Arguments
///
/// - `bytes`: Exact slice of `1`, `2`, `4`, or `8` aligned wire bytes.
/// - `simple_type`: Target XSD integer `DfdlSimpleType`.
/// - `byte_order`: Schema `dfdl:byteOrder` (`BigEndian` or `LittleEndian`).
///
/// # Returns
///
/// `Some(DfdlValue)` for `1`, `2`, `4`, or `8`-byte slices; `None` for any other slice length
/// (e.g., `3`, `5`, `6`, `7` bytes or empty slices).
///
/// # Normative References
///
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:byteOrder`)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (`binaryNumberRep="binary"`)
#[inline]
#[must_use]
pub fn decode_aligned_int_slice(
    bytes: &[u8],
    simple_type: DfdlSimpleType,
    byte_order: ByteOrder,
) -> Option<DfdlValue> {
    // Delegate to `decode_aligned_int_arena` so both paths share one decoding implementation.
    match decode_aligned_int_arena(bytes, simple_type, byte_order)? {
        ArenaValue::Byte(v) => Some(DfdlValue::Byte(v)),
        ArenaValue::Short(v) => Some(DfdlValue::Short(v)),
        ArenaValue::Int(v) => Some(DfdlValue::Int(v)),
        ArenaValue::Long(v) => Some(DfdlValue::Long(v)),
        ArenaValue::UnsignedByte(v) => Some(DfdlValue::UnsignedByte(v)),
        ArenaValue::UnsignedShort(v) => Some(DfdlValue::UnsignedShort(v)),
        ArenaValue::UnsignedInt(v) => Some(DfdlValue::UnsignedInt(v)),
        ArenaValue::UnsignedLong(v) => Some(DfdlValue::UnsignedLong(v)),
        _ => None,
    }
}

/// Decodes a byte-aligned `1`, `2`, `4`, or `8`-byte raw unsigned `u64` integer directly in host endianness.
///
/// Used by fast-path binary boolean parsing under MSB-first `bit_order`, where raw unsigned
/// bit patterns are compared against `true_rep`/`false_rep` without sign extension.
///
/// # Arguments
///
/// - `bytes`: Exact slice of `1`, `2`, `4`, or `8` aligned wire bytes.
/// - `byte_order`: Schema `dfdl:byteOrder` (`BigEndian` or `LittleEndian`).
///
/// # Returns
///
/// `Some(u64)` zero-extended to 64 bits for `1`, `2`, `4`, or `8`-byte slices; `None` otherwise.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:byteOrder`)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary Boolean Properties)
#[inline]
#[must_use]
pub fn decode_aligned_raw_u64(bytes: &[u8], byte_order: ByteOrder) -> Option<u64> {
    match (bytes, byte_order) {
        // 1-byte value zero-extends regardless of byte order.
        (&[b0], _) => Some(u64::from(b0)),
        (&[b0, b1], ByteOrder::BigEndian) => Some(u64::from(u16::from_be_bytes([b0, b1]))),
        (&[b0, b1], ByteOrder::LittleEndian) => Some(u64::from(u16::from_le_bytes([b0, b1]))),
        (&[b0, b1, b2, b3], ByteOrder::BigEndian) => {
            Some(u64::from(u32::from_be_bytes([b0, b1, b2, b3])))
        }
        (&[b0, b1, b2, b3], ByteOrder::LittleEndian) => {
            Some(u64::from(u32::from_le_bytes([b0, b1, b2, b3])))
        }
        (&[b0, b1, b2, b3, b4, b5, b6, b7], ByteOrder::BigEndian) => {
            Some(u64::from_be_bytes([b0, b1, b2, b3, b4, b5, b6, b7]))
        }
        (&[b0, b1, b2, b3, b4, b5, b6, b7], ByteOrder::LittleEndian) => {
            Some(u64::from_le_bytes([b0, b1, b2, b3, b4, b5, b6, b7]))
        }
        // Other byte widths fall back to `BitReader`.
        _ => None,
    }
}

/// Encodes the low bytes of `raw_u64` into an aligned `1`, `2`, `4`, or `8`-byte destination slice.
///
/// Assumes `BitOrder::MostSignificantBitFirst` and byte alignment at the destination cursor.
///
/// # Arguments
///
/// - `dst`: Destination slice whose length determines how many low bytes of `raw_u64` are written.
/// - `raw_u64`: Raw two's-complement or unsigned bit pattern (extracted via `extract_binary_int_raw_u64`).
/// - `byte_order`: Schema `dfdl:byteOrder` (`BigEndian` or `LittleEndian`).
///
/// # Returns
///
/// `true` when `dst.len()` is `1`, `2`, `4`, or `8` and the bytes were written; `false` for
/// unsupported slice lengths.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:byteOrder`)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (`binaryNumberRep="binary"`)
#[inline]
pub fn encode_aligned_int_slice(dst: &mut [u8], raw_u64: u64, byte_order: ByteOrder) -> bool {
    match (dst, byte_order) {
        // 1-byte write truncates to the lowest octet regardless of byte order.
        ([d0], _) => {
            *d0 = raw_u64 as u8;
            true
        }
        // 2-byte big-endian and little-endian encodings.
        ([d0, d1], ByteOrder::BigEndian) => {
            let [b0, b1] = (raw_u64 as u16).to_be_bytes();
            *d0 = b0;
            *d1 = b1;
            true
        }
        ([d0, d1], ByteOrder::LittleEndian) => {
            let [b0, b1] = (raw_u64 as u16).to_le_bytes();
            *d0 = b0;
            *d1 = b1;
            true
        }
        // 4-byte big-endian and little-endian encodings.
        ([d0, d1, d2, d3], ByteOrder::BigEndian) => {
            let [b0, b1, b2, b3] = (raw_u64 as u32).to_be_bytes();
            *d0 = b0;
            *d1 = b1;
            *d2 = b2;
            *d3 = b3;
            true
        }
        ([d0, d1, d2, d3], ByteOrder::LittleEndian) => {
            let [b0, b1, b2, b3] = (raw_u64 as u32).to_le_bytes();
            *d0 = b0;
            *d1 = b1;
            *d2 = b2;
            *d3 = b3;
            true
        }
        // 8-byte big-endian and little-endian bulk copies.
        (out @ [_, _, _, _, _, _, _, _], ByteOrder::BigEndian) => {
            out.copy_from_slice(&raw_u64.to_be_bytes());
            true
        }
        (out @ [_, _, _, _, _, _, _, _], ByteOrder::LittleEndian) => {
            out.copy_from_slice(&raw_u64.to_le_bytes());
            true
        }
        // Other lengths are handled by `BitWriter::write_bits`.
        _ => false,
    }
}

/// Writes a multi-bit binary integer to `writer` using canonical byte reordering when needed.
///
/// Shared by `UnparserEngine::write_ordered_binary_int`, `DirectArenaUnparser`, and the generic
/// fixed-binary sequence executor.
///
/// # Normative References
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`byteOrder`)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Binary Integers)
#[inline]
pub fn write_ordered_binary_int<BS: dfdl_io::ByteSink + ?Sized>(
    writer: &mut dfdl_io::BitWriter<BS>,
    raw_u64: u64,
    bits: usize,
    needs_byte_swap: bool,
) -> DFDLResult<()> {
    let val_u64 = if needs_byte_swap {
        dfdl_io::order_integer_bytes_unparse(raw_u64, bits, ByteOrder::LittleEndian)
    } else {
        raw_u64
    };
    writer.write_bits(val_u64, bits)
}

/// Parameters passed to [`validate_binary_length_constraints_core`] from parser or unparser.
#[derive(Debug, Clone, Copy)]
pub struct BinaryLengthConstraintInput<'a> {
    /// Resolved XSD simple type, if known statically.
    pub simple_type: Option<DfdlSimpleType>,
    /// `true` when the element is `xs:string` (or untyped string).
    pub is_string_type: bool,
    /// `true` when the element is `xs:hexBinary` (either by schema type or runtime value).
    pub is_hex_binary: bool,
    /// `true` when the element represents a binary integer or decimal value.
    pub is_binary_num: bool,
    /// `true` when the element represents a binary float, double, or boolean.
    pub is_float_or_bool: bool,
    /// Effective `dfdl:lengthKind` (after any unparse `MeasureStrip` override).
    pub eff_len_kind: dfdl_sir::types::LengthKind,
    /// Declared `dfdl:lengthUnits`.
    pub length_units: dfdl_sir::types::LengthUnits,
    /// Active `dfdl:binaryNumberRep`.
    pub binary_number_rep: dfdl_sir::types::BinaryNumberRep,
    /// Resolved explicit/prefixed bit length, if bounded.
    pub requested_bits_opt: Option<usize>,
    /// Effective signedness for arbitrary-width `xs:decimal`/`xs:integer` (or runtime value).
    pub eff_signed: bool,
    /// `true` when 1-bit signed binary integers are disallowed by tunable.
    pub disallow_signed_1bit: bool,
    /// Error kind (`SchemaDefinition` for static lengths, `Parse`/`Unparse` for runtime lengths).
    pub rt_len_err_kind: dfdl_core::error::DFDLErrorKind,
    /// Diagnostic prefix matching `rt_len_err_kind`.
    pub rt_len_prefix: &'a str,
}

/// Validates shared DFDL 1.0 §12.3.1 / §12.3.5 / §13.7.1 binary length and representation
/// constraints symmetrically for both parser and unparser.
pub fn validate_binary_length_constraints_core(
    input: &BinaryLengthConstraintInput<'_>,
) -> DFDLResult<()> {
    use dfdl_core::error::{DFDLError, DFDLErrorKind};
    use dfdl_sir::types::{BinaryNumberRep, LengthKind, LengthUnits};

    // Rule 1: `lengthUnits="characters"` is forbidden for non-string binary types under explicit/prefixed length.
    if !input.is_string_type
        && input.length_units == LengthUnits::Characters
        && matches!(
            input.eff_len_kind,
            LengthKind::Explicit | LengthKind::Prefixed
        )
    {
        return Err(DFDLError::sde_static(
            dfdl_types::SdeKind::InvalidPropertyValue,
            "Schema Definition Error: dfdl:lengthUnits=\"characters\" is not allowed with non-string binary representation",
        ));
    }
    // Rule 2: `lengthKind="pattern"` only applies to `xs:string` or `xs:hexBinary`.
    if input.eff_len_kind == LengthKind::Pattern && !input.is_string_type && !input.is_hex_binary {
        return Err(DFDLError::sde_static(
            dfdl_types::SdeKind::IncompatiblePropertyForType,
            "Schema Definition Error: lengthKind=\"pattern\" is not allowed for non-string/hexBinary binary representation",
        ));
    }
    // Rule 3: `delimited` and `endOfParent` are disallowed for binary floats, booleans, and standard binary numbers.
    if matches!(
        input.eff_len_kind,
        LengthKind::Delimited | LengthKind::EndOfParent
    ) && (input.is_float_or_bool
        || (input.is_binary_num && input.binary_number_rep == BinaryNumberRep::Binary))
    {
        let lk_name = match input.eff_len_kind {
            LengthKind::Delimited => "delimited",
            _ => "endOfParent",
        };
        return Err(DFDLError::sde(
            dfdl_types::SdeKind::IncompatiblePropertyForType,
            &alloc::format!(
                "Schema Definition Error: lengthKind=\"{}\" is not allowed for binary number/float/boolean",
                lk_name
            ),
        ));
    }
    // Rule 4a: Bit-width bounds for two's-complement / unsigned `binaryNumberRep="binary"` numbers.
    if input.binary_number_rep == BinaryNumberRep::Binary {
        if let Some(bits) = input.requested_bits_opt {
            if input.is_binary_num {
                let err_class = match input.rt_len_err_kind {
                    DFDLErrorKind::Unparse => {
                        dfdl_types::ErrorClass::default_for(DFDLErrorKind::Unparse)
                    }
                    other => dfdl_types::ErrorClass::Parse(dfdl_types::ParseKind::ValueOutOfRange)
                        .project_to_kind(other),
                };
                if !input.eff_signed && bits == 0 {
                    let msg = alloc::format!(
                        "{}: unsigned binary number: minimum length is 1 bit(s), but {} out of range",
                        input.rt_len_prefix, bits
                    );
                    return Err(DFDLError::from_class(err_class, &msg));
                }
                if input.eff_signed && bits < 2 && (bits == 0 || input.disallow_signed_1bit) {
                    let msg = alloc::format!(
                        "{}: signed binary number: minimum length is 2 bit(s), but {} out of range",
                        input.rt_len_prefix,
                        bits
                    );
                    return Err(DFDLError::from_class(err_class, &msg));
                }
                let (min_bits, max_bits) = match input.simple_type {
                    Some(DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte) => (1, 8),
                    Some(DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort) => (1, 16),
                    Some(DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt) => (1, 32),
                    Some(DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong) => (1, 64),
                    _ => (0, 0),
                };
                if max_bits > 0 && (bits < min_bits || bits > max_bits) {
                    let msg = alloc::format!(
                        "{}: Length in bits {} out of range. Expected between {} and {} for {:?}",
                        input.rt_len_prefix,
                        bits,
                        min_bits,
                        max_bits,
                        input.simple_type.unwrap_or(DfdlSimpleType::Long)
                    );
                    return Err(DFDLError::from_class(err_class, &msg));
                }
            }
        }
    }
    // Rule 4b: Binary `xs:boolean` must have bit length in `1..=32` (DFDL 1.0 §13.10).
    if input.simple_type == Some(DfdlSimpleType::Boolean) {
        if let Some(bits) = input.requested_bits_opt {
            if bits == 0 || bits > 32 {
                return Err(DFDLError::from_class(
                    dfdl_types::ErrorClass::Parse(dfdl_types::ParseKind::ValueOutOfRange)
                        .project_to_kind(input.rt_len_err_kind),
                    &alloc::format!(
                        "{}: binary xs:boolean length in bits must be 1..=32, got {}",
                        input.rt_len_prefix,
                        bits
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// Returns the number of days in `month` (`1..=12`) for proleptic Gregorian `year`.
///
/// # Arguments
///
/// - `year`: Positive Gregorian calendar year (e.g. `2026`).
/// - `month`: 1-based month number (`1` = January .. `12` = December).
///
/// # Returns
///
/// Days in the given month (`28..=31`), or `0` if `month` is outside `1..=12`.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Gregorian date/time value space)
#[inline]
const fn days_in_gregorian_month(year: i32, month: u8) -> u8 {
    match month {
        // Months with 31 days: Jan, Mar, May, Jul, Aug, Oct, Dec.
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        // Months with 30 days: Apr, Jun, Sep, Nov.
        4 | 6 | 9 | 11 => 30,
        // February uses the standard Gregorian 4/100/400 leap-year rule.
        2 => {
            let is_leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
            if is_leap {
                29
            } else {
                28
            }
        }
        // Out-of-range month returns 0 so `day <= max_day` checks fail safely.
        _ => 0,
    }
}

/// Unpacks a single big-endian packed BCD byte into `(high_digit, low_digit)`.
///
/// # Arguments
///
/// - `byte`: Packed BCD byte containing two 4-bit decimal nibbles (MSN first).
///
/// # Returns
///
/// `Some((hi, lo))` where both `hi` and `lo` are in `0..=9`; `None` if either nibble is `0xA..=0xF`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (`binaryCalendarRep="bcd"`)
#[inline]
fn read_bcd_byte(byte: u8) -> Option<(u8, u8)> {
    let hi = byte >> 4;
    let lo = byte & 0x0F;
    // Reject non-decimal BCD nibbles (`0xA..=0xF`).
    if hi > 9 || lo > 9 {
        return None;
    }
    Some((hi, lo))
}

/// Strictly decodes a packed BCD date/time value according to a generic SIR `BcdNumericLayout`.
///
/// Iterates the compiled nibble slots in `layout`, validates every BCD nibble (`0..=9`) and
/// calendar component range (including Gregorian days-in-month and `dfdl:calendarCenturyStart`
/// two-digit year windowing), and constructs the corresponding compact `DfdlValue`.
///
/// # Arguments
///
/// - `layout`: Pre-compiled SIR `BcdNumericLayout` describing field slots, byte length, and pivot year.
/// - `bytes`: Exact wire byte slice for the BCD calendar element.
///
/// # Returns
///
/// `Ok(DfdlValue::Time | DfdlValue::Date | DfdlValue::DateTime)` using zero-allocation `Calendar*`
/// binary variants.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Parse` directly on mismatched slice length, non-decimal BCD nibbles,
/// year `0000`, out-of-range month/day/hour/minute/second, or unsupported `simple_type` rather
/// than silently falling back to general execution.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) (Calendar Pattern Syntax)
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (`binaryCalendarRep="bcd"`, `calendarCenturyStart`)
///
/// Calls [`decode_bcd_layout_strict_with_reference_year`] using the ambient reference year
/// (`current_utc_year()`).
pub fn decode_bcd_layout_strict(
    layout: &dfdl_sir::semantic::BcdNumericLayout,
    bytes: &[u8],
) -> DFDLResult<DfdlValue> {
    decode_bcd_layout_strict_with_reference_year(layout, bytes, None)
}

/// Decodes a packed-BCD binary calendar layout strictly with an optional deterministic
/// `reference_year` for two-digit years (`dfdl:calendarCenturyStart`, GFD.240 §13.11),
/// returning an inline [`ArenaValue`] directly without constructing an intermediate [`DfdlValue`].
///
/// # Arguments
///
/// - `layout`: Precompiled [`dfdl_sir::semantic::BcdNumericLayout`].
/// - `bytes`: Exact packed-BCD wire bytes matching `layout.byte_len`.
/// - `reference_year`: Optional deterministic reference year for 2-digit year resolution.
///
/// # Returns
///
/// `ArenaValue::Time`, `ArenaValue::Date`, or `ArenaValue::DateTime` on valid strict BCD input.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Parse` on length mismatches, non-BCD nibbles (`0xA..=0xF`), or
/// out-of-range calendar components.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) (Calendar Pattern Syntax)
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (`binaryCalendarRep="bcd"`, `calendarCenturyStart`)
pub fn decode_bcd_layout_arena_strict_with_reference_year(
    layout: &dfdl_sir::semantic::BcdNumericLayout,
    bytes: &[u8],
    reference_year: Option<i32>,
) -> DFDLResult<ArenaValue> {
    use dfdl_sir::semantic::BcdFieldKind;

    // Shared constructor for uniform strict BCD parse errors.
    let parse_err = || {
        DFDLError::parse_static(
            dfdl_types::ParseKind::InvalidPackedNibble,
            "Parse Error: Invalid binary BCD calendar value",
        )
    };
    // Require exact byte length matching the compiled BCD layout.
    if bytes.len() != usize::from(layout.byte_len) {
        return Err(parse_err());
    }

    // Component accumulators populated in arbitrary slot order from `layout.active_slots()`.
    let mut year: i32 = 0;
    let mut month: u8 = 0;
    let mut day: u8 = 0;
    let mut hour: u8 = 0;
    let mut minute: u8 = 0;
    let mut second: u8 = 0;

    for slot in layout.active_slots() {
        // Every compiled numeric BCD slot starts on a whole-byte boundary (`nibble_offset` is even).
        let byte_idx = usize::from(slot.nibble_offset / 2);
        match slot.kind {
            BcdFieldKind::Year4 => {
                // Read two consecutive BCD bytes (4 digits: century + year-in-century).
                let b0 = *bytes.get(byte_idx).ok_or_else(parse_err)?;
                let b1 = *bytes
                    .get(byte_idx.saturating_add(1))
                    .ok_or_else(parse_err)?;
                let (d0, d1) = read_bcd_byte(b0).ok_or_else(parse_err)?;
                let (d2, d3) = read_bcd_byte(b1).ok_or_else(parse_err)?;
                let y = i32::from(d0)
                    .saturating_mul(1000)
                    .saturating_add(i32::from(d1).saturating_mul(100))
                    .saturating_add(i32::from(d2).saturating_mul(10))
                    .saturating_add(i32::from(d3));
                // XML Schema 1.0 forbids year `0000`.
                if y == 0 {
                    return Err(parse_err());
                }
                year = y;
            }
            BcdFieldKind::Year2 => {
                // Resolve 2-digit year `00..=99` via GFD.240 §13.11 sliding 100-year window.
                let b = *bytes.get(byte_idx).ok_or_else(parse_err)?;
                let (d0, d1) = read_bcd_byte(b).ok_or_else(parse_err)?;
                let yy = i32::from(d0.saturating_mul(10).saturating_add(d1));
                let ref_year = reference_year.unwrap_or_else(super::calendar::current_utc_year);
                year = super::calendar::resolve_two_digit_year(yy, layout.century_start, ref_year);
            }
            BcdFieldKind::Month => {
                // Decode and validate 1-based month (`01..=12`).
                let b = *bytes.get(byte_idx).ok_or_else(parse_err)?;
                let (d0, d1) = read_bcd_byte(b).ok_or_else(parse_err)?;
                month = d0.saturating_mul(10).saturating_add(d1);
                if !(1..=12).contains(&month) {
                    return Err(parse_err());
                }
            }
            BcdFieldKind::Day => {
                // Defer upper-bound check until both `year` and `month` have been decoded.
                let b = *bytes.get(byte_idx).ok_or_else(parse_err)?;
                let (d0, d1) = read_bcd_byte(b).ok_or_else(parse_err)?;
                day = d0.saturating_mul(10).saturating_add(d1);
            }
            BcdFieldKind::Hour24 => {
                // Decode and validate 24-hour clock hour (`00..=23`).
                let b = *bytes.get(byte_idx).ok_or_else(parse_err)?;
                let (d0, d1) = read_bcd_byte(b).ok_or_else(parse_err)?;
                let h = d0.saturating_mul(10).saturating_add(d1);
                if h > 23 {
                    return Err(parse_err());
                }
                hour = h;
            }
            BcdFieldKind::Hour12 => {
                // Decode 12-hour clock hour (`01..=12`) and normalize `12` to `00` for ISO time.
                let b = *bytes.get(byte_idx).ok_or_else(parse_err)?;
                let (d0, d1) = read_bcd_byte(b).ok_or_else(parse_err)?;
                let h = d0.saturating_mul(10).saturating_add(d1);
                if !(1..=12).contains(&h) {
                    return Err(parse_err());
                }
                hour = if h == 12 { 0 } else { h };
            }
            BcdFieldKind::Minute => {
                // Decode and validate minute (`00..=59`).
                let b = *bytes.get(byte_idx).ok_or_else(parse_err)?;
                let (d0, d1) = read_bcd_byte(b).ok_or_else(parse_err)?;
                minute = d0.saturating_mul(10).saturating_add(d1);
                if minute > 59 {
                    return Err(parse_err());
                }
            }
            BcdFieldKind::Second => {
                // Decode and validate second (`00..=59`; leap second `60` is rejected in strict BCD).
                let b = *bytes.get(byte_idx).ok_or_else(parse_err)?;
                let (d0, d1) = read_bcd_byte(b).ok_or_else(parse_err)?;
                second = d0.saturating_mul(10).saturating_add(d1);
                if second > 59 {
                    return Err(parse_err());
                }
            }
        }
    }

    // Validate day-of-month against the decoded `(year, month)` Gregorian calendar bounds.
    if matches!(
        layout.simple_type,
        DfdlSimpleType::Date | DfdlSimpleType::DateTime
    ) {
        let max_day = days_in_gregorian_month(year, month);
        if day == 0 || day > max_day {
            return Err(parse_err());
        }
    }

    // Materialize the compact inline arena calendar value for `layout.simple_type`.
    match layout.simple_type {
        DfdlSimpleType::Time => Ok(ArenaValue::Time(BinaryTime::from_hms(hour, minute, second))),
        DfdlSimpleType::Date => {
            if u16::try_from(year).is_err() {
                return Err(parse_err());
            }
            Ok(ArenaValue::Date(BinaryDate::from_ymd(year, month, day)))
        }
        DfdlSimpleType::DateTime => {
            if u16::try_from(year).is_err() {
                return Err(parse_err());
            }
            Ok(ArenaValue::DateTime(BinaryDateTime::from_ymdhms(
                year, month, day, hour, minute, second,
            )))
        }
        _ => Err(parse_err()),
    }
}

/// Decodes a packed-BCD binary calendar layout strictly with an optional deterministic
/// `reference_year` for two-digit years (`dfdl:calendarCenturyStart`, GFD.240 §13.11).
///
/// Delegates to [`decode_bcd_layout_arena_strict_with_reference_year`] so general and
/// direct-arena execution share one strict BCD decoder implementation.
pub fn decode_bcd_layout_strict_with_reference_year(
    layout: &dfdl_sir::semantic::BcdNumericLayout,
    bytes: &[u8],
    reference_year: Option<i32>,
) -> DFDLResult<DfdlValue> {
    match decode_bcd_layout_arena_strict_with_reference_year(layout, bytes, reference_year)? {
        ArenaValue::Time(t) => Ok(DfdlValue::Time(CalendarTime::Binary(t))),
        ArenaValue::Date(d) => Ok(DfdlValue::Date(CalendarDate::Binary(d))),
        ArenaValue::DateTime(dt) => Ok(DfdlValue::DateTime(CalendarDateTime::Binary(dt))),
        _ => Err(DFDLError::parse_static(
            dfdl_types::ParseKind::InvalidPackedNibble,
            "Parse Error: Invalid binary BCD calendar value",
        )),
    }
}

/// Parses two ASCII decimal digit bytes (`'0'..='9'`) into a `u8` in `0..=99`.
///
/// # Arguments
///
/// - `b0`: Tens ASCII byte.
/// - `b1`: Ones ASCII byte.
///
/// # Returns
///
/// `Some(value)` in `0..=99` if both bytes are ASCII digits; `None` otherwise.
#[inline]
fn parse_2ascii(b0: u8, b1: u8) -> Option<u8> {
    if !b0.is_ascii_digit() || !b1.is_ascii_digit() {
        return None;
    }
    Some(
        b0.saturating_sub(b'0')
            .saturating_mul(10)
            .saturating_add(b1.saturating_sub(b'0')),
    )
}

/// Packs a two-digit decimal integer (`0..=99`) into one big-endian packed BCD byte.
///
/// # Arguments
///
/// - `val`: Two-digit decimal value (`0..=99`; caller guarantees range).
///
/// # Returns
///
/// Byte with `val / 10` in the high nibble (`bits 7..4`) and `val % 10` in the low nibble (`bits 3..0`).
#[inline]
fn pack_2digits(val: u8) -> u8 {
    ((val / 10) << 4) | (val % 10)
}

/// Parses a canonical lexical `xs:time` string (`HH:MM:SS`) without time zones or fractional seconds.
///
/// # Arguments
///
/// - `raw`: Raw lexical `xs:time` string (leading/trailing whitespace is trimmed).
///
/// # Returns
///
/// `Some((hour, minute, second))` when `raw.trim()` is exactly `HH:MM:SS` with `hour < 24`,
/// `minute < 60`, and `second < 60`; `None` for non-canonical spellings (`24:00:00`, `.sss`, `Z`, offsets).
fn parse_raw_ascii_hms(raw: &str) -> Option<(u8, u8, u8)> {
    // Match exact 8-byte `HH:MM:SS` layout; any suffix (timezone or fraction) returns `None`.
    let [h1, h2, b':', m1, m2, b':', s1, s2] = *raw.trim().as_bytes() else {
        return None;
    };
    let (hh, mm, ss) = (
        parse_2ascii(h1, h2)?,
        parse_2ascii(m1, m2)?,
        parse_2ascii(s1, s2)?,
    );
    // Reject `24:00:00` and out-of-range clock components.
    (hh < 24 && mm < 60 && ss < 60).then_some((hh, mm, ss))
}

/// Parses a canonical lexical `xs:date` string (`YYYY-MM-DD`) without time zones or negative/5-digit years.
///
/// # Arguments
///
/// - `raw`: Raw lexical `xs:date` string (leading/trailing whitespace is trimmed).
///
/// # Returns
///
/// `Some((year, month, day))` when `raw.trim()` is a valid Gregorian `YYYY-MM-DD` with
/// `year` in `1..=9999`; `None` otherwise.
fn parse_raw_ascii_ymd(raw: &str) -> Option<(u16, u8, u8)> {
    // Match exact 10-byte `YYYY-MM-DD` layout; time zones or signed years fall back.
    let [y0, y1, y2, y3, b'-', m1, m2, b'-', d1, d2] = *raw.trim().as_bytes() else {
        return None;
    };
    let (y_hi, y_lo, mo, da) = (
        parse_2ascii(y0, y1)?,
        parse_2ascii(y2, y3)?,
        parse_2ascii(m1, m2)?,
        parse_2ascii(d1, d2)?,
    );
    let yr = u16::from(y_hi)
        .saturating_mul(100)
        .saturating_add(u16::from(y_lo));
    // Enforce non-zero year, valid month, and Gregorian day bounds.
    (yr != 0
        && (1..=12).contains(&mo)
        && da != 0
        && da <= days_in_gregorian_month(i32::from(yr), mo))
    .then_some((yr, mo, da))
}

/// Parses a canonical lexical `xs:dateTime` string (`YYYY-MM-DDTHH:MM:SS`) without time zones or fractional seconds.
///
/// # Arguments
///
/// - `raw`: Raw lexical `xs:dateTime` string (leading/trailing whitespace is trimmed).
///
/// # Returns
///
/// `Some((year, month, day, hour, minute, second))` when `raw.trim()` matches `YYYY-MM-DDTHH:MM:SS`
/// with valid Gregorian date and `< 24:00:00` time; `None` otherwise.
fn parse_raw_ascii_ymdhms(raw: &str) -> Option<(u16, u8, u8, u8, u8, u8)> {
    // Match exact 19-byte `YYYY-MM-DDTHH:MM:SS` layout; fractional/timezone suffixes fall back.
    let [y0, y1, y2, y3, b'-', m1, m2, b'-', d1, d2, b'T', h1, h2, b':', mn1, mn2, b':', s1, s2] =
        *raw.trim().as_bytes()
    else {
        return None;
    };
    let (y_hi, y_lo, mo, da, hh, mm, ss) = (
        parse_2ascii(y0, y1)?,
        parse_2ascii(y2, y3)?,
        parse_2ascii(m1, m2)?,
        parse_2ascii(d1, d2)?,
        parse_2ascii(h1, h2)?,
        parse_2ascii(mn1, mn2)?,
        parse_2ascii(s1, s2)?,
    );
    let yr = u16::from(y_hi)
        .saturating_mul(100)
        .saturating_add(u16::from(y_lo));
    // Validate Gregorian calendar date and sub-24h clock bounds.
    (yr != 0
        && (1..=12).contains(&mo)
        && da != 0
        && da <= days_in_gregorian_month(i32::from(yr), mo)
        && hh < 24
        && mm < 60
        && ss < 60)
        .then_some((yr, mo, da, hh, mm, ss))
}

/// Encodes an infoset date/time `DfdlValue` directly into packed BCD bytes using a compiled SIR
/// `BcdNumericLayout`, returning `false` whenever non-canonical suffixes (timezones, fractional
/// seconds, `24:00:00`, out-of-range years) require general calendar formatting or error reporting.
///
/// # Arguments
///
/// - `layout`: Pre-compiled SIR `BcdNumericLayout` specifying slot offsets and `byte_len`.
/// - `val`: Infoset calendar `DfdlValue` (`Time`, `Date`, or `DateTime`, either `Binary` or `Raw`).
/// - `dst`: Destination byte slice whose length must equal `layout.byte_len`.
///
/// # Returns
///
/// `true` if `dst` was completely populated with packed BCD bytes; `false` if `dst.len()`
/// mismatches or `val` requires general calendar unparsing/validation.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) (Calendar Pattern Syntax)
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (`binaryCalendarRep="bcd"`)
#[inline]
fn validate_binary_time_parts(t: &dfdl_infoset::BinaryTime) -> Option<(u16, u8, u8, u8, u8, u8)> {
    if !t.tz.is_none() || t.frac_digits != 0 || t.hour >= 24 || t.minute >= 60 || t.second >= 60 {
        return None;
    }
    Some((0, 0, 0, t.hour, t.minute, t.second))
}

#[inline]
fn validate_binary_date_parts(d: &dfdl_infoset::BinaryDate) -> Option<(u16, u8, u8, u8, u8, u8)> {
    if !d.tz.is_none()
        || d.year <= 0
        || d.year > 9999
        || !(1..=12).contains(&d.month)
        || d.day == 0
        || d.day > days_in_gregorian_month(d.year, d.month)
    {
        return None;
    }
    Some((d.year as u16, d.month, d.day, 0, 0, 0))
}

#[inline]
fn validate_binary_datetime_parts(
    dt: &dfdl_infoset::BinaryDateTime,
) -> Option<(u16, u8, u8, u8, u8, u8)> {
    if !dt.tz.is_none()
        || dt.frac_digits != 0
        || dt.year <= 0
        || dt.year > 9999
        || !(1..=12).contains(&dt.month)
        || dt.day == 0
        || dt.day > days_in_gregorian_month(dt.year, dt.month)
        || dt.hour >= 24
        || dt.minute >= 60
        || dt.second >= 60
    {
        return None;
    }
    Some((
        dt.year as u16,
        dt.month,
        dt.day,
        dt.hour,
        dt.minute,
        dt.second,
    ))
}

/// Encodes validated `(year, month, day, hour, minute, second)` calendar fields into `dst` per `layout`.
///
/// # Returns
///
/// `true` if `dst` matches `layout.byte_len` and all BCD slots were encoded; `false` otherwise.
pub fn encode_bcd_layout_parts(
    layout: &dfdl_sir::semantic::BcdNumericLayout,
    parts: (u16, u8, u8, u8, u8, u8),
    dst: &mut [u8],
) -> bool {
    use dfdl_sir::semantic::BcdFieldKind;

    let (year, month, day, hour, minute, second) = parts;

    // Require exact wire buffer size matching the compiled layout.
    if dst.len() != usize::from(layout.byte_len) {
        return false;
    }
    // Write each active layout slot directly into its precomputed byte position in `dst`.
    for slot in layout.active_slots() {
        let byte_idx = usize::from(slot.nibble_offset / 2);
        match slot.kind {
            BcdFieldKind::Year4 => {
                // Pack 4-digit year across two big-endian BCD bytes (`CC`, `YY`).
                let Some(b0) = dst.get_mut(byte_idx) else {
                    return false;
                };
                *b0 = pack_2digits((year / 100) as u8);
                let Some(b1) = dst.get_mut(byte_idx.saturating_add(1)) else {
                    return false;
                };
                *b1 = pack_2digits((year % 100) as u8);
            }
            BcdFieldKind::Year2 => {
                // Pack low two digits of the year (`00..=99`).
                let Some(b0) = dst.get_mut(byte_idx) else {
                    return false;
                };
                *b0 = pack_2digits((year % 100) as u8);
            }
            BcdFieldKind::Month => {
                let Some(b0) = dst.get_mut(byte_idx) else {
                    return false;
                };
                *b0 = pack_2digits(month);
            }
            BcdFieldKind::Day => {
                let Some(b0) = dst.get_mut(byte_idx) else {
                    return false;
                };
                *b0 = pack_2digits(day);
            }
            BcdFieldKind::Hour24 => {
                let Some(b0) = dst.get_mut(byte_idx) else {
                    return false;
                };
                *b0 = pack_2digits(hour);
            }
            BcdFieldKind::Hour12 => {
                // Map midnight/noon (`0` and `12`) to `12` in 12-hour clock representation.
                let h12 = match hour.checked_rem(12) {
                    Some(0) | None => 12u8,
                    Some(v) => v,
                };
                let Some(b0) = dst.get_mut(byte_idx) else {
                    return false;
                };
                *b0 = pack_2digits(h12);
            }
            BcdFieldKind::Minute => {
                let Some(b0) = dst.get_mut(byte_idx) else {
                    return false;
                };
                *b0 = pack_2digits(minute);
            }
            BcdFieldKind::Second => {
                let Some(b0) = dst.get_mut(byte_idx) else {
                    return false;
                };
                *b0 = pack_2digits(second);
            }
        }
    }
    true
}

/// Encodes a calendar `DfdlValue` into BCD bytes according to a precomputed `BcdNumericLayout`.
///
/// Returns `true` when `val` matches `layout.simple_type` and fits in `dst`, or `false` to fall
/// back to the general calendar encoder.
pub fn encode_bcd_layout(
    layout: &dfdl_sir::semantic::BcdNumericLayout,
    val: &DfdlValue,
    dst: &mut [u8],
) -> bool {
    use dfdl_infoset::{CalendarDate, CalendarDateTime, CalendarTime};

    // Extract canonical `(year, month, day, hour, minute, second)` components or bail out to fallback.
    let Some(parts) = (match (layout.simple_type, val) {
        (DfdlSimpleType::Time, DfdlValue::Time(CalendarTime::Binary(t))) => {
            validate_binary_time_parts(t)
        }
        (DfdlSimpleType::Time, DfdlValue::Time(CalendarTime::Raw(raw))) => {
            parse_raw_ascii_hms(raw).map(|(hh, mm, ss)| (0, 0, 0, hh, mm, ss))
        }
        (DfdlSimpleType::Date, DfdlValue::Date(CalendarDate::Binary(d))) => {
            validate_binary_date_parts(d)
        }
        (DfdlSimpleType::Date, DfdlValue::Date(CalendarDate::Raw(raw))) => {
            parse_raw_ascii_ymd(raw).map(|(yr, mo, da)| (yr, mo, da, 0, 0, 0))
        }
        (DfdlSimpleType::DateTime, DfdlValue::DateTime(CalendarDateTime::Binary(dt))) => {
            validate_binary_datetime_parts(dt)
        }
        (DfdlSimpleType::DateTime, DfdlValue::DateTime(CalendarDateTime::Raw(raw))) => {
            parse_raw_ascii_ymdhms(raw)
        }
        // Mismatched `DfdlValue` variant for `layout.simple_type` delegates to general unparser.
        _ => None,
    }) else {
        return false;
    };

    encode_bcd_layout_parts(layout, parts, dst)
}

/// Encodes a compacted [`ArenaValue`] calendar directly into packed BCD bytes (`dst`).
///
/// Mirrors [`encode_bcd_layout`] with zero heap allocation, resolving `DateRaw`/`TimeRaw`/
/// `DateTimeRaw` spans against `bytes_slab`.
pub fn encode_bcd_layout_arena(
    layout: &dfdl_sir::semantic::BcdNumericLayout,
    val: &dfdl_infoset::ArenaValue,
    bytes_slab: &[u8],
    dst: &mut [u8],
) -> bool {
    use dfdl_infoset::ArenaValue;

    let slab_str = |span: dfdl_infoset::ArenaBytesSpan| -> Option<&str> {
        let start = span.offset as usize;
        let end = start.checked_add(span.len as usize)?;
        let raw = bytes_slab.get(start..end)?;
        core::str::from_utf8(raw).ok()
    };

    let Some(parts) = (match (layout.simple_type, *val) {
        (DfdlSimpleType::Time, ArenaValue::Time(ref t)) => validate_binary_time_parts(t),
        (DfdlSimpleType::Time, ArenaValue::TimeRaw(span)) => {
            let Some(raw) = slab_str(span) else {
                return false;
            };
            parse_raw_ascii_hms(raw).map(|(hh, mm, ss)| (0, 0, 0, hh, mm, ss))
        }
        (DfdlSimpleType::Date, ArenaValue::Date(ref d)) => validate_binary_date_parts(d),
        (DfdlSimpleType::Date, ArenaValue::DateRaw(span)) => {
            let Some(raw) = slab_str(span) else {
                return false;
            };
            parse_raw_ascii_ymd(raw).map(|(yr, mo, da)| (yr, mo, da, 0, 0, 0))
        }
        (DfdlSimpleType::DateTime, ArenaValue::DateTime(ref dt)) => {
            validate_binary_datetime_parts(dt)
        }
        (DfdlSimpleType::DateTime, ArenaValue::DateTimeRaw(span)) => {
            let Some(raw) = slab_str(span) else {
                return false;
            };
            parse_raw_ascii_ymdhms(raw)
        }
        _ => None,
    }) else {
        return false;
    };

    encode_bcd_layout_parts(layout, parts, dst)
}

/// Converts an integer `ArenaValue` into a non-negative `usize` for array `occursCount` checks.
pub fn arena_value_to_usize(val: dfdl_infoset::ArenaValue) -> Option<usize> {
    let signed: i64 = match val {
        dfdl_infoset::ArenaValue::Int(v) => i64::from(v),
        dfdl_infoset::ArenaValue::Long(v) => v,
        dfdl_infoset::ArenaValue::Short(v) => i64::from(v),
        dfdl_infoset::ArenaValue::Byte(v) => i64::from(v),
        dfdl_infoset::ArenaValue::UnsignedInt(v) => i64::from(v),
        dfdl_infoset::ArenaValue::UnsignedShort(v) => i64::from(v),
        dfdl_infoset::ArenaValue::UnsignedByte(v) => i64::from(v),
        dfdl_infoset::ArenaValue::UnsignedLong(v) => i64::try_from(v).ok()?,
        _ => return None,
    };
    usize::try_from(signed).ok()
}

/// Extracts optional integer `true`/`false` representations from `BinaryBooleanRep` pairs.
pub fn extract_bool_reps(
    true_rep: dfdl_sir::types::BinaryBooleanRep,
    false_rep: dfdl_sir::types::BinaryBooleanRep,
) -> (Option<u64>, Option<u64>) {
    let t = match true_rep {
        dfdl_sir::types::BinaryBooleanRep::Value(v) => u64::try_from(v).ok(),
        _ => None,
    };
    let f = match false_rep {
        dfdl_sir::types::BinaryBooleanRep::Value(v) => u64::try_from(v).ok(),
        _ => None,
    };
    (t, f)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_encode_fixed_ascii_padded_with_policy() {
        let mut buf = [0u8; 2];
        // `replace_invalid = false` rejects non-ASCII input.
        assert!(!encode_fixed_ascii_padded_with_policy(
            &mut buf,
            "aé",
            Some(b'_'),
            TextJustification::Left,
            false
        ));
        // `replace_invalid = true` substitutes non-ASCII scalar with `b'?'` at exact width.
        assert!(encode_fixed_ascii_padded_with_policy(
            &mut buf,
            "aé",
            None,
            TextJustification::None,
            true
        ));
        assert_eq!(&buf, b"a?");

        // Padded Left, Right, and Center match `encode_fixed_ascii_padded` placement.
        let mut buf4 = [0u8; 4];
        assert!(encode_fixed_ascii_padded_with_policy(
            &mut buf4,
            "é",
            Some(b'_'),
            TextJustification::Left,
            true
        ));
        assert_eq!(&buf4, b"?___");

        assert!(encode_fixed_ascii_padded_with_policy(
            &mut buf4,
            "é",
            Some(b'_'),
            TextJustification::Right,
            true
        ));
        assert_eq!(&buf4, b"___?");

        assert!(encode_fixed_ascii_padded_with_policy(
            &mut buf4,
            "é",
            Some(b'_'),
            TextJustification::Center,
            true
        ));
        assert_eq!(&buf4, b"__?_");

        // Missing pad byte rejects under-length replacement string.
        assert!(!encode_fixed_ascii_padded_with_policy(
            &mut buf4,
            "é",
            None,
            TextJustification::Left,
            true
        ));
    }

    /// Verifies exact parity between direct `ArenaValue` decoders and their `DfdlValue` wrappers
    /// across integer widths, endianness, signedness, invalid lengths, and strict BCD calendars.
    #[test]
    fn test_direct_arena_scalar_decoders_parity() {
        let int_types = [
            DfdlSimpleType::Byte,
            DfdlSimpleType::Short,
            DfdlSimpleType::Int,
            DfdlSimpleType::Long,
            DfdlSimpleType::UnsignedByte,
            DfdlSimpleType::UnsignedShort,
            DfdlSimpleType::UnsignedInt,
            DfdlSimpleType::UnsignedLong,
        ];
        let slices: &[&[u8]] = &[
            &[0xFE],
            &[0x80, 0x01],
            &[0xFE, 0xED, 0xFA, 0xCE],
            &[0x80, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07],
        ];
        for &st in &int_types {
            for &bo in &[ByteOrder::BigEndian, ByteOrder::LittleEndian] {
                for &raw in slices {
                    let av = decode_aligned_int_arena(raw, st, bo);
                    let dv = decode_aligned_int_slice(raw, st, bo);
                    let mapped = av.and_then(|v| match v {
                        ArenaValue::Byte(x) => Some(DfdlValue::Byte(x)),
                        ArenaValue::Short(x) => Some(DfdlValue::Short(x)),
                        ArenaValue::Int(x) => Some(DfdlValue::Int(x)),
                        ArenaValue::Long(x) => Some(DfdlValue::Long(x)),
                        ArenaValue::UnsignedByte(x) => Some(DfdlValue::UnsignedByte(x)),
                        ArenaValue::UnsignedShort(x) => Some(DfdlValue::UnsignedShort(x)),
                        ArenaValue::UnsignedInt(x) => Some(DfdlValue::UnsignedInt(x)),
                        ArenaValue::UnsignedLong(x) => Some(DfdlValue::UnsignedLong(x)),
                        _ => None,
                    });
                    assert!(mapped.is_some());
                    assert_eq!(mapped, dv);
                }
                assert!(decode_aligned_int_arena(&[1, 2, 3], st, bo).is_none());
                assert!(decode_aligned_int_slice(&[1, 2, 3], st, bo).is_none());
            }
        }

        // Strict BCD Date, Time, and DateTime with deterministic 2-digit year resolution.
        let date_pat = dfdl_sir::common::CompiledCalendarPattern::compile(
            "yyMMdd",
            Some(DfdlSimpleType::Date),
        );
        assert!(date_pat.is_ok());
        if let Ok(pat) = date_pat {
            let layout = dfdl_sir::semantic::BcdNumericLayout::try_compile(
                DfdlSimpleType::Date,
                3,
                &pat,
                None,
                None,
                50,
            );
            assert!(layout.is_some());
            if let Some(date_layout) = layout {
                assert_eq!(
                    decode_bcd_layout_arena_strict_with_reference_year(
                        &date_layout,
                        &[0x26, 0x12, 0x22],
                        Some(2026),
                    )
                    .ok(),
                    Some(ArenaValue::Date(BinaryDate::from_ymd(2026, 12, 22)))
                );
                assert_eq!(
                    decode_bcd_layout_strict_with_reference_year(
                        &date_layout,
                        &[0x26, 0x12, 0x22],
                        Some(2026),
                    )
                    .ok(),
                    Some(DfdlValue::Date(CalendarDate::from_ymd(2026, 12, 22)))
                );
                assert!(decode_bcd_layout_arena_strict_with_reference_year(
                    &date_layout,
                    &[0x26, 0x1A, 0x22],
                    Some(2026),
                )
                .is_err());
            }
        }

        let time_pat = dfdl_sir::common::CompiledCalendarPattern::compile(
            "HHmmss",
            Some(DfdlSimpleType::Time),
        );
        assert!(time_pat.is_ok());
        if let Ok(pat) = time_pat {
            let layout = dfdl_sir::semantic::BcdNumericLayout::try_compile(
                DfdlSimpleType::Time,
                3,
                &pat,
                None,
                None,
                50,
            );
            assert!(layout.is_some());
            if let Some(time_layout) = layout {
                assert_eq!(
                    decode_bcd_layout_arena_strict_with_reference_year(
                        &time_layout,
                        &[0x21, 0x19, 0x13],
                        None,
                    )
                    .ok(),
                    Some(ArenaValue::Time(BinaryTime::from_hms(21, 19, 13)))
                );
            }
        }

        let dt_pat = dfdl_sir::common::CompiledCalendarPattern::compile(
            "yyyyMMddHHmmss",
            Some(DfdlSimpleType::DateTime),
        );
        assert!(dt_pat.is_ok());
        if let Ok(pat) = dt_pat {
            let layout = dfdl_sir::semantic::BcdNumericLayout::try_compile(
                DfdlSimpleType::DateTime,
                7,
                &pat,
                None,
                None,
                50,
            );
            assert!(layout.is_some());
            if let Some(dt_layout) = layout {
                assert_eq!(
                    decode_bcd_layout_arena_strict_with_reference_year(
                        &dt_layout,
                        &[0x20, 0x26, 0x12, 0x22, 0x21, 0x19, 0x13],
                        None,
                    )
                    .ok(),
                    Some(ArenaValue::DateTime(BinaryDateTime::from_ymdhms(
                        2026, 12, 22, 21, 19, 13
                    )))
                );
            }
        }
    }

    #[test]
    fn test_validate_binary_length_constraints_core_matrix() {
        use dfdl_core::error::DFDLErrorKind;
        use dfdl_sir::types::{BinaryNumberRep, LengthKind, LengthUnits};

        let base = BinaryLengthConstraintInput {
            simple_type: Some(DfdlSimpleType::Int),
            is_string_type: false,
            is_hex_binary: false,
            is_binary_num: true,
            is_float_or_bool: false,
            eff_len_kind: LengthKind::Explicit,
            length_units: LengthUnits::Bits,
            binary_number_rep: BinaryNumberRep::Binary,
            requested_bits_opt: Some(16),
            eff_signed: true,
            disallow_signed_1bit: true,
            rt_len_err_kind: DFDLErrorKind::SchemaDefinition,
            rt_len_prefix: "Schema Definition Error",
        };
        assert!(validate_binary_length_constraints_core(&base).is_ok());
        // Disallow lengthUnits="characters" on non-string binary.
        let bad_units = BinaryLengthConstraintInput {
            length_units: LengthUnits::Characters,
            ..base
        };
        assert!(validate_binary_length_constraints_core(&bad_units).is_err());
        // Disallow 1-bit signed when disallow_signed_1bit == true.
        let bad_1bit = BinaryLengthConstraintInput {
            requested_bits_opt: Some(1),
            ..base
        };
        assert!(validate_binary_length_constraints_core(&bad_1bit).is_err());
        // Disallow 64-bit xs:int.
        let bad_wide = BinaryLengthConstraintInput {
            requested_bits_opt: Some(64),
            ..base
        };
        assert!(validate_binary_length_constraints_core(&bad_wide).is_err());
        // Disallow >32-bit binary boolean.
        let bad_bool = BinaryLengthConstraintInput {
            simple_type: Some(DfdlSimpleType::Boolean),
            is_binary_num: false,
            is_float_or_bool: true,
            requested_bits_opt: Some(33),
            rt_len_err_kind: DFDLErrorKind::Parse,
            rt_len_prefix: "Parse Error",
            ..base
        };
        assert!(validate_binary_length_constraints_core(&bad_bool).is_err());
    }
}
