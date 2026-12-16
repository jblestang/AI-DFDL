//! Authoritative low-level binary scalar decoding and encoding primitives shared across
//! general execution (`parser::binary`, `unparser::element::binary`) and specialized
//! fixed-binary sequence execution (`W03`).

extern crate alloc;
use alloc::string::String;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::{DfdlSimpleType, DfdlValue};
use crate::io::traits::{BitOrder, ByteOrder};
use crate::schema::ir::BinaryBooleanRep;

/// Returns effective byte order when reading a `bits`-wide scalar given active bitstream `bit_order`.
///
/// Under `LeastSignificantBitFirst`, `BitReader::read_bits` already assembles multi-byte values
/// in little-endian bit/byte significance, so little-endian reversal is already complete.
#[inline]
#[must_use]
pub(crate) const fn effective_int_byte_order_parse(
    byte_order: ByteOrder,
    bit_order: BitOrder,
) -> ByteOrder {
    if matches!(byte_order, ByteOrder::LittleEndian)
        && matches!(bit_order, BitOrder::LeastSignificantBitFirst)
    {
        ByteOrder::BigEndian
    } else {
        byte_order
    }
}

/// Returns `true` when unparsing a `bits`-wide binary value requires byte-swapping before `BitWriter::write_bits`.
#[inline]
#[must_use]
pub(crate) const fn needs_byte_swap_unparse(
    byte_order: ByteOrder,
    bit_order: BitOrder,
) -> bool {
    matches!(byte_order, ByteOrder::LittleEndian)
        && matches!(bit_order, BitOrder::MostSignificantBitFirst)
}

/// Sign-extends the low `bits` of `val` into `i64` (1-bit signed fields have no sign bit).
#[inline]
#[must_use]
pub(crate) fn sign_extend(val: u64, bits: usize) -> i64 {
    if bits <= 1 || bits >= 64 {
        val as i64
    } else {
        let mask = 1u64 << bits.saturating_sub(1);
        if (val & mask) != 0 {
            (val | (!0u64 << bits)) as i64
        } else {
            val as i64
        }
    }
}

/// Reorders and widens/truncates raw bits read from `BitReader` into the typed [`DfdlValue`] for `simple_type`.
#[inline]
#[must_use]
pub(crate) fn decode_binary_standard_int_bits(
    raw_u64: u64,
    simple_type: DfdlSimpleType,
    bits: usize,
    int_byte_order: ByteOrder,
) -> DfdlValue {
    let single_byte_natural = matches!(
        simple_type,
        DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte
    );
    let ordered = if single_byte_natural || bits <= 8 {
        raw_u64
    } else {
        crate::util::order_integer_bytes(raw_u64, bits, int_byte_order)
    };
    match simple_type {
        DfdlSimpleType::Int => DfdlValue::Int(sign_extend(ordered, bits) as i32),
        DfdlSimpleType::Long => DfdlValue::Long(sign_extend(ordered, bits)),
        DfdlSimpleType::Short => DfdlValue::Short(sign_extend(ordered, bits) as i16),
        DfdlSimpleType::Byte => DfdlValue::Byte(sign_extend(ordered, bits) as i8),
        DfdlSimpleType::UnsignedInt => DfdlValue::UnsignedInt(ordered as u32),
        DfdlSimpleType::UnsignedLong => DfdlValue::UnsignedLong(ordered),
        DfdlSimpleType::UnsignedShort => DfdlValue::UnsignedShort(ordered as u16),
        _ => DfdlValue::UnsignedByte(ordered as u8),
    }
}

/// Extracts the raw `u64` integer bit pattern from an integer [`DfdlValue`] for binary encoding.
#[inline]
#[must_use]
pub(crate) fn extract_binary_int_raw_u64(val: &DfdlValue) -> Option<u64> {
    match val {
        DfdlValue::Byte(v) => Some(u64::from(*v as u8)),
        DfdlValue::Short(v) => Some(u64::from(*v as u16)),
        DfdlValue::Int(v) => Some(u64::from(*v as u32)),
        DfdlValue::Long(v) => Some(*v as u64),
        DfdlValue::UnsignedByte(v) => Some(u64::from(*v)),
        DfdlValue::UnsignedShort(v) => Some(u64::from(*v)),
        DfdlValue::UnsignedInt(v) => Some(u64::from(*v)),
        DfdlValue::UnsignedLong(v) => Some(*v),
        _ => None,
    }
}

/// Reorders raw 32-bit IEEE float bits read from `BitReader`.
#[inline]
#[must_use]
pub(crate) const fn reorder_float32_bits_parse(raw_u32: u32, int_byte_order: ByteOrder) -> u32 {
    match int_byte_order {
        ByteOrder::BigEndian => raw_u32,
        ByteOrder::LittleEndian => raw_u32.swap_bytes(),
    }
}

/// Reorders raw 64-bit IEEE double bits read from `BitReader`.
#[inline]
#[must_use]
pub(crate) const fn reorder_float64_bits_parse(raw_u64: u64, int_byte_order: ByteOrder) -> u64 {
    match int_byte_order {
        ByteOrder::BigEndian => raw_u64,
        ByteOrder::LittleEndian => raw_u64.swap_bytes(),
    }
}

/// Encodes a 32-bit IEEE float into wire bits honoring `needs_byte_swap`.
#[inline]
#[must_use]
pub(crate) const fn encode_ieee_float32_bits(f: f32, needs_byte_swap: bool) -> u32 {
    let raw = f.to_bits();
    if needs_byte_swap {
        raw.swap_bytes()
    } else {
        raw
    }
}

/// Encodes a 64-bit IEEE double into wire bits honoring `needs_byte_swap`.
#[inline]
#[must_use]
pub(crate) const fn encode_ieee_float64_bits(d: f64, needs_byte_swap: bool) -> u64 {
    let raw = d.to_bits();
    if needs_byte_swap {
        raw.swap_bytes()
    } else {
        raw
    }
}

/// Validates and extracts an optional boolean integer rep constrained to `bits`.
#[inline]
pub(crate) fn validate_binary_boolean_rep(
    rep: BinaryBooleanRep,
    bits: usize,
) -> DFDLResult<Option<u64>> {
    let BinaryBooleanRep::Value(v) = rep else {
        return Ok(None);
    };
    if v < 0
        || v > i64::from(u32::MAX)
        || (bits < 32 && (v as u64) >= (1u64 << bits))
    {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &alloc::format!(
                "Schema Definition Error: binary boolean representation {} cannot fit in {} bit(s)",
                v, bits
            ),
        ));
    }
    Ok(Some(v as u64))
}

/// Decodes a binary `xs:boolean` from raw bits against pre-validated `true_rep`/`false_rep`.
#[inline]
pub(crate) fn decode_binary_boolean_bits(
    raw_u64: u64,
    bits: usize,
    int_byte_order: ByteOrder,
    true_rep: Option<u64>,
    false_rep: Option<u64>,
) -> DFDLResult<bool> {
    let ordered = crate::util::order_integer_bytes(raw_u64, bits, int_byte_order);
    match (true_rep, false_rep) {
        (Some(t), Some(f)) => {
            if ordered == t {
                Ok(true)
            } else if ordered == f {
                Ok(false)
            } else {
                Err(DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!(
                        "Parse Error: Unable to parse xs:boolean: Binary boolean value {} matches neither binaryBooleanTrueRep ({}) nor binaryBooleanFalseRep ({})",
                        ordered, t, f
                    ),
                ))
            }
        }
        (Some(t), None) => Ok(ordered == t),
        (None, Some(f)) => Ok(ordered != f),
        (None, None) => Ok(ordered != 0),
    }
}

/// Encodes a boolean into raw integer wire bits (unswapped) for `true_rep`/`false_rep`.
#[inline]
#[must_use]
pub(crate) const fn encode_binary_boolean_bits(
    b: bool,
    bits: usize,
    true_rep: Option<u64>,
    false_rep: Option<u64>,
) -> u64 {
    let mask = if bits >= 64 {
        u64::MAX
    } else {
        (1u64 << bits).wrapping_sub(1)
    };
    if b {
        if let Some(t) = true_rep {
            t
        } else {
            match false_rep {
                Some(f) => (!f) & mask,
                None => 1 & mask,
            }
        }
    } else if let Some(f) = false_rep {
        f
    } else {
        match true_rep {
            Some(0) => mask,
            _ => 0,
        }
    }
}

/// Decodes fixed-width ASCII bytes strictly (`replace_invalid = false`) or via Unicode replacement (`true`).
#[inline]
pub(crate) fn decode_fixed_ascii_bytes(bytes: &[u8], replace_invalid: bool) -> DFDLResult<String> {
    if bytes.is_ascii() {
        core::str::from_utf8(bytes).map(String::from).map_err(|_| {
            DFDLError::new_static(DFDLErrorKind::Parse, "Parse Error: Invalid ASCII byte sequence")
        })
    } else if replace_invalid {
        crate::encoding::EncodingKind::Ascii.decode_text_bytes(bytes)
    } else {
        Err(DFDLError::new_static(
            DFDLErrorKind::Parse,
            "Parse Error: Non-ASCII byte encountered under encodingErrorPolicy='error'",
        ))
    }
}
