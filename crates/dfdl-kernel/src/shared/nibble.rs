//! Shared nibble-packed (`packed`, `bcd`, `ibm4690Packed`) framing and I/O codec primitives.
//!
//! # Architecture Role
//! Consolidates representation constants (`min_bits`, `pad_byte`, `high_pad_nibble`, labels),
//! nibble-alignment validation, bounded bit-level reads, and padded nibble/byte writes used
//! symmetrically by `dfdl-parser` (`binary.rs`, `prefix.rs`) and `dfdl-unparser`
//! (`nibble_packed.rs`, `element/binary/scalars.rs`, `framing/prefix/payload.rs`).
//!
//! # Normative References
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary numbers)
//! - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Packed / BCD / IBM4690)

use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::util::try_push;
use dfdl_io::{BitReader, BitWriter, ByteSink, ByteSource};
use dfdl_sir::types::{BinaryCalendarRep, BinaryNumberRep, LengthUnits};

/// Unified representation tag covering IBM packed decimal, unsigned BCD, and IBM 4690 packed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NibbleRep {
    /// IBM Comp-3 packed decimal (min 8 bits: 1 digit + 1 sign nibble, pad `0x00` / `0x0`).
    Packed,
    /// Unsigned binary-coded decimal (min 4 bits, pad `0x00` / `0x0`).
    Bcd,
    /// IBM 4690 packed decimal (min 4 bits, pad `0xFF` / `0xF`).
    Ibm4690Packed,
}

impl NibbleRep {
    /// Converts a [`BinaryNumberRep`] into a `NibbleRep`, returning `None` for standard `Binary`.
    #[inline]
    #[must_use]
    pub const fn from_binary_number_rep(rep: BinaryNumberRep) -> Option<Self> {
        match rep {
            BinaryNumberRep::Packed => Some(Self::Packed),
            BinaryNumberRep::Bcd => Some(Self::Bcd),
            BinaryNumberRep::Ibm4690Packed => Some(Self::Ibm4690Packed),
            BinaryNumberRep::Binary => None,
        }
    }

    /// Converts a [`BinaryCalendarRep`] into a `NibbleRep`, returning `None` for epoch reps.
    #[inline]
    #[must_use]
    pub const fn from_binary_calendar_rep(rep: BinaryCalendarRep) -> Option<Self> {
        match rep {
            BinaryCalendarRep::Packed => Some(Self::Packed),
            BinaryCalendarRep::Bcd => Some(Self::Bcd),
            BinaryCalendarRep::Ibm4690Packed => Some(Self::Ibm4690Packed),
            BinaryCalendarRep::BinarySeconds | BinaryCalendarRep::BinaryMilliseconds => None,
        }
    }

    /// Minimum legal bit width (`8` for IBM packed decimal, `4` for BCD and IBM 4690).
    #[inline]
    #[must_use]
    pub const fn min_bits(self) -> usize {
        match self {
            Self::Packed => 8,
            Self::Bcd | Self::Ibm4690Packed => 4,
        }
    }

    /// Full-byte leading pad octet (`0x00` for Packed/BCD, `0xFF` for IBM 4690).
    #[inline]
    #[must_use]
    pub const fn pad_byte(self) -> u8 {
        match self {
            Self::Packed | Self::Bcd => 0x00,
            Self::Ibm4690Packed => 0xFF,
        }
    }

    /// High-nibble pad value for odd-nibble widths (`0x00` for Packed/BCD, `0x0F` for IBM 4690).
    #[inline]
    #[must_use]
    pub const fn high_pad_nibble(self) -> u8 {
        match self {
            Self::Packed | Self::Bcd => 0x00,
            Self::Ibm4690Packed => 0x0F,
        }
    }

    /// Short canonical representation label used in diagnostics.
    #[inline]
    #[must_use]
    pub const fn rep_label(self) -> &'static str {
        match self {
            Self::Packed => "packed",
            Self::Bcd => "bcd",
            Self::Ibm4690Packed => "ibm4690Packed",
        }
    }

    /// Validates that `bits` is at least `self.min_bits()` and a multiple of 4.
    #[inline]
    pub fn validate_nibble_bits(self, bits: usize, err_kind: DFDLErrorKind) -> DFDLResult<()> {
        let min_bits = self.min_bits();
        if bits < min_bits || !bits.is_multiple_of(4) {
            let prefix = match err_kind {
                DFDLErrorKind::Parse => "Parse Error",
                DFDLErrorKind::Unparse => "Unparse Error",
                _ => "Schema Definition Error",
            };
            return Err(DFDLError::from_class(
                dfdl_types::ErrorClass::Parse(dfdl_types::ParseKind::ValueOutOfRange)
                    .project_to_kind(err_kind),
                &alloc::format!(
                    "{}: Length {} bits invalid for {} (minimum {} bits, multiple of 4)",
                    prefix,
                    bits,
                    self.rep_label(),
                    min_bits
                ),
            ));
        }
        Ok(())
    }

    /// Reads an exact bounded nibble-packed payload from `reader`, synthesizing a leading
    /// `self.high_pad_nibble()` when `bits % 8 == 4`.
    pub fn read_exact_nibble_bytes<B: ByteSource + ?Sized>(
        self,
        reader: &mut BitReader<B>,
        length_val: usize,
        units: LengthUnits,
        err_kind: DFDLErrorKind,
        read_bits_fn: impl FnMut(&mut BitReader<B>, usize) -> DFDLResult<u64>,
    ) -> DFDLResult<Vec<u8>> {
        let mut read_bits = read_bits_fn;
        let mut bytes = Vec::new();
        let odd_pad = self.high_pad_nibble();
        if units == LengthUnits::Bits {
            let err_prefix = if err_kind == DFDLErrorKind::Parse {
                "Parse Error"
            } else {
                "Schema Definition Error"
            };
            if length_val == 0 {
                return Err(DFDLError::from_class(
                    dfdl_types::ErrorClass::Parse(dfdl_types::ParseKind::ValueOutOfRange)
                        .project_to_kind(err_kind),
                    &alloc::format!(
                        "{}: The given length in bits 0 out of range (must be greater than 0) when using packed binary formats",
                        err_prefix
                    ),
                ));
            }
            if !length_val.is_multiple_of(4) {
                return Err(DFDLError::from_class(
                    dfdl_types::ErrorClass::Parse(dfdl_types::ParseKind::ValueOutOfRange)
                        .project_to_kind(err_kind),
                    &alloc::format!(
                        "{}: The given length ({} bits) must be a multiple of 4 when using packed binary formats",
                        err_prefix, length_val
                    ),
                ));
            }
            if reader.available_bits() < length_val {
                return Err(reader.insufficient_bits_err(length_val));
            }
            let rem8 = length_val % 8;
            let full_bytes = length_val / 8;
            if rem8 == 4 {
                let first_nibble = read_bits(reader, 4)? as u8;
                try_push(&mut bytes, ((odd_pad & 0x0F) << 4) | (first_nibble & 0x0F))?;
            }
            for _ in 0..full_bytes {
                let b = read_bits(reader, 8)? as u8;
                try_push(&mut bytes, b)?;
            }
        } else {
            let needed_bits = length_val.saturating_mul(8);
            if reader.available_bits() < needed_bits {
                return Err(reader.insufficient_bits_err(needed_bits));
            }
            for _ in 0..length_val {
                let b = read_bits(reader, 8)? as u8;
                try_push(&mut bytes, b)?;
            }
        }
        Ok(bytes)
    }
}

/// Writes packed/BCD/IBM4690 bytes with exact 4-bit nibble or 8-bit byte framing and overflow checks.
///
/// Unified implementation backing `UnparserEngine::write_nibble_packed_bytes`.
pub fn write_nibble_packed_bytes_to_writer<BS: ByteSink + ?Sized>(
    writer: &mut BitWriter<BS>,
    bytes: &[u8],
    rep: NibbleRep,
    requested_bits_opt: Option<usize>,
    len_err_kind: DFDLErrorKind,
) -> DFDLResult<()> {
    let min_bits = rep.min_bits();
    let pad_byte = rep.pad_byte();
    let high_pad_nibble = rep.high_pad_nibble();
    let rep_label = rep.rep_label();
    let Some(bits) = requested_bits_opt else {
        return writer.write_bytes(bytes);
    };
    if bits < min_bits || !bits.is_multiple_of(4) {
        let err_prefix = if len_err_kind == DFDLErrorKind::Unparse {
            "Unparse Error"
        } else {
            "Schema Definition Error"
        };
        return Err(DFDLError::from_class(
            dfdl_types::ErrorClass::Parse(dfdl_types::ParseKind::ValueOutOfRange)
                .project_to_kind(len_err_kind),
            &alloc::format!(
                "{}: Length {} bits invalid for {} (minimum {} bits, multiple of 4)",
                err_prefix,
                bits,
                rep_label,
                min_bits
            ),
        ));
    }
    let rem8 = bits % 8;
    if rem8 == 0 {
        let target_bytes = bits / 8;
        if bytes.len() > target_bytes {
            return Err(DFDLError::unparse(
                dfdl_types::UnparseKind::ValueOutOfRange,
                &alloc::format!(
                    "Unparse Error: {} byte length ({}) exceeds explicit length ({} bytes)",
                    rep_label,
                    bytes.len(),
                    target_bytes
                ),
            ));
        }
        let pad = target_bytes.saturating_sub(bytes.len());
        for _ in 0..pad {
            writer.write_bits(u64::from(pad_byte), 8)?;
        }
        for &b in bytes {
            writer.write_bits(u64::from(b), 8)?;
        }
        return Ok(());
    }

    let target_nibbles = bits / 4;
    let first_hi = bytes.first().copied().unwrap_or(0) >> 4;
    let has_synth_pad = !bytes.is_empty() && first_hi == (high_pad_nibble & 0x0F);
    let active_nibbles = bytes
        .len()
        .saturating_mul(2)
        .saturating_sub(usize::from(has_synth_pad));
    if active_nibbles > target_nibbles {
        return Err(DFDLError::unparse(
            dfdl_types::UnparseKind::ValueOutOfRange,
            &alloc::format!(
                "Unparse Error: {} nibble length ({}) exceeds explicit length ({} bits)",
                rep_label,
                active_nibbles,
                bits
            ),
        ));
    }
    let pad_nibbles = target_nibbles.saturating_sub(active_nibbles);
    for _ in 0..pad_nibbles {
        writer.write_bits(u64::from(high_pad_nibble & 0x0F), 4)?;
    }
    if has_synth_pad {
        if let Some((&first, rest)) = bytes.split_first() {
            writer.write_bits(u64::from(first & 0x0F), 4)?;
            for &b in rest {
                writer.write_bits(u64::from(b), 8)?;
            }
        }
    } else {
        for &b in bytes {
            writer.write_bits(u64::from(b), 8)?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use dfdl_io::{BitOrder, ByteOrder, SliceByteSource, VecByteSink};

    #[test]
    fn test_nibble_rep_metadata_and_validation() {
        assert_eq!(NibbleRep::Packed.min_bits(), 8);
        assert_eq!(NibbleRep::Bcd.min_bits(), 4);
        assert_eq!(NibbleRep::Ibm4690Packed.pad_byte(), 0xFF);
        assert_eq!(NibbleRep::Ibm4690Packed.high_pad_nibble(), 0x0F);
        assert!(NibbleRep::Packed
            .validate_nibble_bits(4, DFDLErrorKind::SchemaDefinition)
            .is_err());
        assert!(NibbleRep::Bcd
            .validate_nibble_bits(12, DFDLErrorKind::Parse)
            .is_ok());
        assert!(NibbleRep::Bcd
            .validate_nibble_bits(6, DFDLErrorKind::Parse)
            .is_err());
    }

    #[test]
    fn test_nibble_roundtrip_odd_width() {
        let mut w = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Synthetic leading 0x0 nibble in [0x01, 0x2C] stripped cleanly for 12-bit (3-nibble) packed write.
        write_nibble_packed_bytes_to_writer(
            &mut w,
            &[0x01, 0x2C],
            NibbleRep::Packed,
            Some(12),
            DFDLErrorKind::SchemaDefinition,
        )
        .unwrap();
        w.flush_align(0).unwrap();
        let bytes = w.into_sink().into_vec();
        assert_eq!(bytes, alloc::vec![0x12, 0xC0]);

        let mut r = BitReader::new(
            SliceByteSource::new(&bytes),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let decoded = NibbleRep::Packed
            .read_exact_nibble_bytes(
                &mut r,
                12,
                LengthUnits::Bits,
                DFDLErrorKind::Parse,
                |rd, n| rd.read_bits(n),
            )
            .unwrap();
        assert_eq!(decoded, alloc::vec![0x01, 0x2C]);
    }
}
