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

/// Fast-decodes 3-byte BCD `HHmmss`/`hhmmss` `xs:time` directly to `"HH:MM:SS"`, returning `None`
/// when general calendar parsing should handle non-standard options, invalid nibbles, or rollover.
#[inline]
pub(crate) fn try_decode_bcd_hhmmss_3bytes(
    bytes: [u8; 3],
    props: &crate::schema::ir::ResolvedProperties,
    cal_lang_override: Option<&str>,
    cal_tz_override: Option<&str>,
) -> Option<String> {
    if !props.calendar_pattern_kind_explicit() {
        return None;
    }
    let pat = props.calendar_pattern_str()?;
    if !matches!(pat, "HHmmss" | "hhmmss") {
        return None;
    }
    let eff_tz = cal_tz_override.or_else(|| props.calendar_time_zone_str());
    if !eff_tz.is_none_or(|tz| tz.is_empty() || tz == "UTC") {
        return None;
    }
    let eff_lang = cal_lang_override.or_else(|| props.calendar_language_str());
    if !eff_lang.is_none_or(|lang| lang == "en") {
        return None;
    }

    let [b0, b1, b2] = bytes;
    let (h1, h2) = (b0 >> 4, b0 & 0x0F);
    let (m1, m2) = (b1 >> 4, b1 & 0x0F);
    let (s1, s2) = (b2 >> 4, b2 & 0x0F);
    if h1 > 9 || h2 > 9 || m1 > 9 || m2 > 9 || s1 > 9 || s2 > 9 {
        return None;
    }
    let hh = h1.saturating_mul(10).saturating_add(h2);
    let mm = m1.saturating_mul(10).saturating_add(m2);
    let ss = s1.saturating_mul(10).saturating_add(s2);
    let is_12h = pat == "hhmmss";
    let valid_hms = mm <= 59 && ss <= 59 && if is_12h { (1..=12).contains(&hh) } else { hh <= 23 };
    if !valid_hms {
        return None;
    }
    let (out_h1, out_h2) = if is_12h && hh == 12 {
        (b'0', b'0')
    } else {
        (b'0'.saturating_add(h1), b'0'.saturating_add(h2))
    };
    let mut out = String::with_capacity(8);
    for &b in &[
        out_h1,
        out_h2,
        b':',
        b'0'.saturating_add(m1),
        b'0'.saturating_add(m2),
        b':',
        b'0'.saturating_add(s1),
        b'0'.saturating_add(s2),
    ] {
        out.push(b as char);
    }
    Some(out)
}

/// Fast-encodes an `xs:time` `"HH:MM:SS"` string into 3 packed BCD bytes (`HHmmss`/`hhmmss`),
/// returning `None` when general calendar unparsing should handle non-standard properties or errors.
#[inline]
pub(crate) fn try_encode_bcd_hhmmss_3bytes(
    s_val: &str,
    props: &crate::schema::ir::ResolvedProperties,
    cal_lang_override: Option<&str>,
    cal_tz_override: Option<&str>,
) -> Option<[u8; 3]> {
    if !props.calendar_pattern_kind_explicit()
        || props.length_units != crate::schema::ir::LengthUnits::Bytes
        || props.length != Some(3)
        || props.length_prop.as_ref().is_some_and(|p| p.is_expression())
    {
        return None;
    }
    let pat = props.calendar_pattern_str()?;
    if !matches!(pat, "HHmmss" | "hhmmss") {
        return None;
    }
    if props.calendar_language_prop().is_some_and(|p| p.is_expression())
        || props.calendar_time_zone_prop().is_some_and(|p| p.is_expression())
    {
        return None;
    }
    let eff_tz = cal_tz_override.or_else(|| props.calendar_time_zone_str());
    if !eff_tz.is_none_or(|tz| tz.is_empty() || tz == "UTC") {
        return None;
    }
    let eff_lang = cal_lang_override.or_else(|| props.calendar_language_str());
    if !eff_lang.is_none_or(|lang| lang == "en") {
        return None;
    }

    let s_trimmed = s_val.trim();
    if s_trimmed.starts_with("24:") {
        return None;
    }
    let [h1, h2, b':', m1, m2, b':', s1, s2] = *s_trimmed.as_bytes() else {
        return None;
    };
    if ![h1, h2, m1, m2, s1, s2].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let hh = h1
        .saturating_sub(b'0')
        .saturating_mul(10)
        .saturating_add(h2.saturating_sub(b'0'));
    let mm = m1
        .saturating_sub(b'0')
        .saturating_mul(10)
        .saturating_add(m2.saturating_sub(b'0'));
    let ss = s1
        .saturating_sub(b'0')
        .saturating_mul(10)
        .saturating_add(s2.saturating_sub(b'0'));
    if hh >= 24 || mm >= 60 || ss >= 60 {
        return None;
    }
    let (d0, d1) = if pat == "hhmmss" {
        let h12 = match hh.checked_rem(12) {
            Some(0) | None => 12u8,
            Some(v) => v,
        };
        (h12 / 10, h12 % 10)
    } else {
        (h1.saturating_sub(b'0'), h2.saturating_sub(b'0'))
    };
    let b0 = (d0 << 4) | d1;
    let b1 = (m1.saturating_sub(b'0') << 4) | m2.saturating_sub(b'0');
    let b2 = (s1.saturating_sub(b'0') << 4) | s2.saturating_sub(b'0');
    Some([b0, b1, b2])
}
