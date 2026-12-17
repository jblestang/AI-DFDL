//! Authoritative low-level binary scalar decoding and encoding primitives shared across
//! general execution (`parser::binary`, `unparser::element::binary`) and specialized
//! fixed-binary sequence execution (`W03`).

extern crate alloc;
use alloc::string::String;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::{DfdlSimpleType, DfdlValue};
use crate::io::traits::{BitOrder, ByteOrder};
use crate::schema::types::BinaryBooleanRep;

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

/// Decodes a byte-aligned `1/2/4/8`-byte binary integer slice under MSB-first `bit_order` directly without `BitReader`.
#[inline]
#[must_use]
pub(crate) fn decode_aligned_int_slice(
    bytes: &[u8],
    simple_type: DfdlSimpleType,
    byte_order: ByteOrder,
) -> Option<DfdlValue> {
    let raw_signed: i64 = match (bytes, byte_order) {
        ([b0], _) => {
            let v = *b0;
            return Some(match simple_type {
                DfdlSimpleType::Byte => DfdlValue::Byte(v as i8),
                DfdlSimpleType::Short => DfdlValue::Short(i16::from(v as i8)),
                DfdlSimpleType::Int => DfdlValue::Int(i32::from(v as i8)),
                DfdlSimpleType::Long => DfdlValue::Long(i64::from(v as i8)),
                DfdlSimpleType::UnsignedByte => DfdlValue::UnsignedByte(v),
                DfdlSimpleType::UnsignedShort => DfdlValue::UnsignedShort(u16::from(v)),
                DfdlSimpleType::UnsignedInt => DfdlValue::UnsignedInt(u32::from(v)),
                _ => DfdlValue::UnsignedLong(u64::from(v)),
            });
        }
        (&[b0, b1], ByteOrder::BigEndian) => i64::from(i16::from_be_bytes([b0, b1])),
        (&[b0, b1], ByteOrder::LittleEndian) => i64::from(i16::from_le_bytes([b0, b1])),
        (&[b0, b1, b2, b3], ByteOrder::BigEndian) => i64::from(i32::from_be_bytes([b0, b1, b2, b3])),
        (&[b0, b1, b2, b3], ByteOrder::LittleEndian) => i64::from(i32::from_le_bytes([b0, b1, b2, b3])),
        (&[b0, b1, b2, b3, b4, b5, b6, b7], ByteOrder::BigEndian) => {
            i64::from_be_bytes([b0, b1, b2, b3, b4, b5, b6, b7])
        }
        (&[b0, b1, b2, b3, b4, b5, b6, b7], ByteOrder::LittleEndian) => {
            i64::from_le_bytes([b0, b1, b2, b3, b4, b5, b6, b7])
        }
        _ => return None,
    };
    let mask_unsigned: u64 = match bytes.len() {
        2 => (raw_signed as u16) as u64,
        4 => (raw_signed as u32) as u64,
        _ => raw_signed as u64,
    };
    Some(match simple_type {
        DfdlSimpleType::Byte => DfdlValue::Byte(raw_signed as i8),
        DfdlSimpleType::Short => DfdlValue::Short(raw_signed as i16),
        DfdlSimpleType::Int => DfdlValue::Int(raw_signed as i32),
        DfdlSimpleType::Long => DfdlValue::Long(raw_signed),
        DfdlSimpleType::UnsignedByte => DfdlValue::UnsignedByte(mask_unsigned as u8),
        DfdlSimpleType::UnsignedShort => DfdlValue::UnsignedShort(mask_unsigned as u16),
        DfdlSimpleType::UnsignedInt => DfdlValue::UnsignedInt(mask_unsigned as u32),
        _ => DfdlValue::UnsignedLong(mask_unsigned),
    })
}

/// Decodes a byte-aligned `1/2/4/8`-byte raw `u64` integer directly in host endianness for booleans.
#[inline]
#[must_use]
pub(crate) fn decode_aligned_raw_u64(bytes: &[u8], byte_order: ByteOrder) -> Option<u64> {
    match (bytes, byte_order) {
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
        _ => None,
    }
}

/// Encodes `raw_u64` into an aligned `1/2/4/8`-byte destination slice.
#[inline]
pub(crate) fn encode_aligned_int_slice(
    dst: &mut [u8],
    raw_u64: u64,
    byte_order: ByteOrder,
) -> bool {
    match (dst, byte_order) {
        ([d0], _) => {
            *d0 = raw_u64 as u8;
            true
        }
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
        (out @ [_, _, _, _, _, _, _, _], ByteOrder::BigEndian) => {
            out.copy_from_slice(&raw_u64.to_be_bytes());
            true
        }
        (out @ [_, _, _, _, _, _, _, _], ByteOrder::LittleEndian) => {
            out.copy_from_slice(&raw_u64.to_le_bytes());
            true
        }
        _ => false,
    }
}

#[inline]
const fn days_in_gregorian_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let is_leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
            if is_leap { 29 } else { 28 }
        }
        _ => 0,
    }
}

#[inline]
fn read_bcd_byte(byte: u8) -> Option<(u8, u8)> {
    let hi = byte >> 4;
    let lo = byte & 0x0F;
    if hi > 9 || lo > 9 {
        return None;
    }
    Some((hi, lo))
}

#[inline]
fn push_2digits(out: &mut String, val: u8) {
    out.push(b'0'.saturating_add(val / 10) as char);
    out.push(b'0'.saturating_add(val % 10) as char);
}

#[inline]
fn push_4digits(out: &mut String, val: u16) {
    out.push(b'0'.saturating_add((val / 1000) as u8) as char);
    out.push(b'0'.saturating_add(((val / 100) % 10) as u8) as char);
    out.push(b'0'.saturating_add(((val / 10) % 10) as u8) as char);
    out.push(b'0'.saturating_add((val % 10) as u8) as char);
}

/// Decodes a packed BCD date/time value according to a generic SIR [`BcdNumericLayout`],
/// returning `None` on invalid BCD nibbles or out-of-range components so general calendar
/// execution handles diagnostics or lax rollover.
pub(crate) fn decode_bcd_layout(
    layout: &crate::schema::semantic::BcdNumericLayout,
    bytes: &[u8],
) -> Option<DfdlValue> {
    use crate::schema::semantic::BcdFieldKind;

    if bytes.len() != usize::from(layout.byte_len) {
        return None;
    }

    let mut year: i32 = 0;
    let mut month: u8 = 0;
    let mut day: u8 = 0;
    let mut hour: u8 = 0;
    let mut minute: u8 = 0;
    let mut second: u8 = 0;

    for slot in layout.active_slots() {
        let byte_idx = usize::from(slot.nibble_offset / 2);
        match slot.kind {
            BcdFieldKind::Year4 => {
                let b0 = *bytes.get(byte_idx)?;
                let b1 = *bytes.get(byte_idx.saturating_add(1))?;
                let (d0, d1) = read_bcd_byte(b0)?;
                let (d2, d3) = read_bcd_byte(b1)?;
                let y = i32::from(d0)
                    .saturating_mul(1000)
                    .saturating_add(i32::from(d1).saturating_mul(100))
                    .saturating_add(i32::from(d2).saturating_mul(10))
                    .saturating_add(i32::from(d3));
                if y == 0 {
                    return None;
                }
                year = y;
            }
            BcdFieldKind::Year2 => {
                let (d0, d1) = read_bcd_byte(*bytes.get(byte_idx)?)?;
                let yy = i32::from(d0.saturating_mul(10).saturating_add(d1));
                let cs = i32::from(layout.century_start);
                year = if cs == 0 || yy < cs {
                    2000i32.saturating_add(yy)
                } else {
                    1900i32.saturating_add(yy)
                };
            }
            BcdFieldKind::Month => {
                let (d0, d1) = read_bcd_byte(*bytes.get(byte_idx)?)?;
                month = d0.saturating_mul(10).saturating_add(d1);
                if !(1..=12).contains(&month) {
                    return None;
                }
            }
            BcdFieldKind::Day => {
                let (d0, d1) = read_bcd_byte(*bytes.get(byte_idx)?)?;
                day = d0.saturating_mul(10).saturating_add(d1);
            }
            BcdFieldKind::Hour24 => {
                let (d0, d1) = read_bcd_byte(*bytes.get(byte_idx)?)?;
                let h = d0.saturating_mul(10).saturating_add(d1);
                if h > 23 {
                    return None;
                }
                hour = h;
            }
            BcdFieldKind::Hour12 => {
                let (d0, d1) = read_bcd_byte(*bytes.get(byte_idx)?)?;
                let h = d0.saturating_mul(10).saturating_add(d1);
                if !(1..=12).contains(&h) {
                    return None;
                }
                hour = if h == 12 { 0 } else { h };
            }
            BcdFieldKind::Minute => {
                let (d0, d1) = read_bcd_byte(*bytes.get(byte_idx)?)?;
                minute = d0.saturating_mul(10).saturating_add(d1);
                if minute > 59 {
                    return None;
                }
            }
            BcdFieldKind::Second => {
                let (d0, d1) = read_bcd_byte(*bytes.get(byte_idx)?)?;
                second = d0.saturating_mul(10).saturating_add(d1);
                if second > 59 {
                    return None;
                }
            }
        }
    }

    if matches!(
        layout.simple_type,
        DfdlSimpleType::Date | DfdlSimpleType::DateTime
    ) {
        let max_day = days_in_gregorian_month(year, month);
        if day == 0 || day > max_day {
            return None;
        }
    }

    match layout.simple_type {
        DfdlSimpleType::Time => {
            let mut out = String::with_capacity(8);
            push_2digits(&mut out, hour);
            out.push(':');
            push_2digits(&mut out, minute);
            out.push(':');
            push_2digits(&mut out, second);
            Some(DfdlValue::Time(out))
        }
        DfdlSimpleType::Date => {
            let y_u16 = u16::try_from(year).ok()?;
            let mut out = String::with_capacity(10);
            push_4digits(&mut out, y_u16);
            out.push('-');
            push_2digits(&mut out, month);
            out.push('-');
            push_2digits(&mut out, day);
            Some(DfdlValue::Date(out))
        }
        DfdlSimpleType::DateTime => {
            let y_u16 = u16::try_from(year).ok()?;
            let mut out = String::with_capacity(19);
            push_4digits(&mut out, y_u16);
            out.push('-');
            push_2digits(&mut out, month);
            out.push('-');
            push_2digits(&mut out, day);
            out.push('T');
            push_2digits(&mut out, hour);
            out.push(':');
            push_2digits(&mut out, minute);
            out.push(':');
            push_2digits(&mut out, second);
            Some(DfdlValue::DateTime(out))
        }
        _ => None,
    }
}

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

#[inline]
fn pack_2digits(val: u8) -> u8 {
    ((val / 10) << 4) | (val % 10)
}

/// Encodes an infoset date/time [`DfdlValue`] directly into packed BCD bytes using a compiled SIR
/// [`BcdNumericLayout`], returning `false` whenever non-canonical suffixes (timezones, fractional
/// seconds, `24:00:00`) require general calendar formatting or error reporting.
pub(crate) fn encode_bcd_layout(
    layout: &crate::schema::semantic::BcdNumericLayout,
    val: &DfdlValue,
    dst: &mut [u8],
) -> bool {
    use crate::schema::semantic::BcdFieldKind;

    if dst.len() != usize::from(layout.byte_len) {
        return false;
    }
    let raw = match (layout.simple_type, val) {
        (DfdlSimpleType::Time, DfdlValue::Time(s)) => s.as_str(),
        (DfdlSimpleType::Date, DfdlValue::Date(s)) => s.as_str(),
        (DfdlSimpleType::DateTime, DfdlValue::DateTime(s)) => s.as_str(),
        _ => return false,
    };
    let s = raw.trim();

    let (year, month, day, hour, minute, second): (u16, u8, u8, u8, u8, u8) =
        match layout.simple_type {
            DfdlSimpleType::Time => {
                let [h1, h2, b':', m1, m2, b':', s1, s2] = *s.as_bytes() else {
                    return false;
                };
                let (Some(hh), Some(mm), Some(ss)) = (
                    parse_2ascii(h1, h2),
                    parse_2ascii(m1, m2),
                    parse_2ascii(s1, s2),
                ) else {
                    return false;
                };
                if hh >= 24 || mm >= 60 || ss >= 60 {
                    return false;
                }
                (0, 0, 0, hh, mm, ss)
            }
            DfdlSimpleType::Date => {
                let [y0, y1, y2, y3, b'-', m1, m2, b'-', d1, d2] = *s.as_bytes() else {
                    return false;
                };
                let (Some(y_hi), Some(y_lo), Some(mo), Some(da)) = (
                    parse_2ascii(y0, y1),
                    parse_2ascii(y2, y3),
                    parse_2ascii(m1, m2),
                    parse_2ascii(d1, d2),
                ) else {
                    return false;
                };
                let yr = u16::from(y_hi)
                    .saturating_mul(100)
                    .saturating_add(u16::from(y_lo));
                if yr == 0
                    || !(1..=12).contains(&mo)
                    || da == 0
                    || da > days_in_gregorian_month(i32::from(yr), mo)
                {
                    return false;
                }
                (yr, mo, da, 0, 0, 0)
            }
            DfdlSimpleType::DateTime => {
                let [y0, y1, y2, y3, b'-', m1, m2, b'-', d1, d2, b'T', h1, h2, b':', mn1, mn2, b':', s1, s2] =
                    *s.as_bytes()
                else {
                    return false;
                };
                let (Some(y_hi), Some(y_lo), Some(mo), Some(da), Some(hh), Some(mm), Some(ss)) = (
                    parse_2ascii(y0, y1),
                    parse_2ascii(y2, y3),
                    parse_2ascii(m1, m2),
                    parse_2ascii(d1, d2),
                    parse_2ascii(h1, h2),
                    parse_2ascii(mn1, mn2),
                    parse_2ascii(s1, s2),
                ) else {
                    return false;
                };
                let yr = u16::from(y_hi)
                    .saturating_mul(100)
                    .saturating_add(u16::from(y_lo));
                if yr == 0
                    || !(1..=12).contains(&mo)
                    || da == 0
                    || da > days_in_gregorian_month(i32::from(yr), mo)
                    || hh >= 24
                    || mm >= 60
                    || ss >= 60
                {
                    return false;
                }
                (yr, mo, da, hh, mm, ss)
            }
            _ => return false,
        };

    for slot in layout.active_slots() {
        let byte_idx = usize::from(slot.nibble_offset / 2);
        match slot.kind {
            BcdFieldKind::Year4 => {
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
