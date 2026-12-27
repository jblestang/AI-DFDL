//! Direction-agnostic framing checks shared between parser and unparser.
//!
//! # Architecture Role
//! Centralizes bit-alignment and raw-byte padding invariants enforced symmetrically by
//! both the parser and unparser kernels, preventing parse/unparse drift on framing rules.
//!
//! # Key Invariants
//! - `dfdl:bitOrder` transitions are checked against 0-based stream bit offsets and must
//!   fall on an exact byte boundary (`bit_pos % 8 == 0`).
//! - Raw-byte pad character entities (`%#rXX;`) are only permitted when the effective
//!   encoding's code-unit width (`encoding_unit_bits`) is at most 8 bits.
//! - Successful checks perform zero heap allocations; error paths format contextual
//!   Schema Definition Error diagnostics.
//!
//! # Normative References
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL string literals and raw-byte entities)
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`dfdl:byteOrder`)
//! - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (`dfdl:bitOrder`)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and framing)
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text representation padding properties)

use dfdl_types::error::{DFDLError, DFDLErrorCode, DFDLResult};

/// Ensures a `dfdl:bitOrder` switch only occurs on a byte boundary.
///
/// DFDL forbids changing `dfdl:bitOrder` mid-byte because bit-significance ordering
/// (`mostSignificantBitFirst` vs. `leastSignificantBitFirst`) governs how bits are packed
/// within each byte. Any misaligned transition is a Runtime Schema Definition Error.
///
/// # Arguments
/// - `bit_pos`: Current 0-based absolute bit position in the input or output bitstream.
///
/// # Returns
/// `Ok(())` when `bit_pos` is byte-aligned (`bit_pos % 8 == 0`).
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` tagged with `DFDLErrorCode::NotByteAligned`
/// when `bit_pos % 8 != 0`.
///
/// # Normative References
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
/// - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
#[inline]
pub fn check_bit_order_byte_boundary(bit_pos: usize) -> DFDLResult<()> {
    // Compute the 0-based intra-byte bit offset (0..=7).
    let rem = bit_pos % 8;
    if rem != 0 {
        // Report 1-based intra-byte bit offset (1..=8) in the SDE diagnostic and attach
        // `NotByteAligned` so callers can distinguish alignment SDEs from general SDEs.
        return Err(DFDLError::sde(dfdl_types::SdeKind::NotByteAligned,
            &alloc::format!(
                "Runtime Schema Definition Error: Can only change bitOrder on a byte boundary (dfdl:bitOrder). Bit position {} is not on a byte boundary",
                rem.saturating_add(1)
            ),
        )
        .with_code(DFDLErrorCode::NotByteAligned));
    }
    Ok(())
}

/// Validates that a raw-byte pad character (`%#rXX;`) is not paired with a multi-byte encoding.
///
/// Raw-byte entities specify a single byte (`0x00..=0xFF`), which cannot represent a valid
/// code unit in encodings whose minimum unit exceeds 8 bits (such as UTF-16 or UTF-32).
/// Single-byte and sub-byte encodings (`encoding_unit_bits <= 8`) are accepted.
///
/// # Arguments
/// - `rb`: Raw byte value (`0x00..=0xFF`) decoded from a `%#rXX;` DFDL string literal.
/// - `eff_enc`: Effective `EncodingKind` resolved for the enclosing element or delimiter.
///
/// # Returns
/// `Ok(())` if `encoding_unit_bits(eff_enc) <= 8`.
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` when `encoding_unit_bits(eff_enc) > 8`.
///
/// # Normative References
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071)
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160)
pub fn check_raw_byte_pad_encoding(
    rb: u8,
    eff_enc: &dfdl_core::encoding::EncodingKind,
) -> DFDLResult<()> {
    // Reject encodings whose minimum code unit is wider than one byte (e.g., UTF-16, UTF-32).
    if dfdl_core::encoding::encoding_unit_bits(eff_enc) > 8 {
        return Err(DFDLError::sde(dfdl_types::SdeKind::IncompatiblePropertyForType,
            &alloc::format!(
                "Schema Definition Error: Raw byte pad character (%#r{:02X};) is not allowed for multi-byte encoding '{}'",
                rb, eff_enc
            ),
        ));
    }
    Ok(())
}

/// Ensures `cursor`'s active `dfdl:bitOrder` matches `target`, enforcing byte-boundary alignment
/// at `align_bit_pos` whenever a transition occurs.
///
/// Uses an inline fast path when the bit order already matches and a cold path for actual
/// switches so hot scalar loops pay only a single branch.
///
/// # Arguments
/// - `cursor`: Parse or unparse [`BitCursor`](dfdl_io::BitCursor).
/// - `align_bit_pos`: Effective alignment bit offset (layer-relative on parser, stream position elsewhere).
/// - `target`: Required [`BitOrder`](dfdl_io::BitOrder).
#[inline(always)]
pub fn ensure_bit_order_at<C: dfdl_io::BitCursor + ?Sized>(
    cursor: &mut C,
    align_bit_pos: usize,
    target: dfdl_io::BitOrder,
) -> DFDLResult<()> {
    if cursor.cursor_bit_order() != target {
        return switch_bit_order_at(cursor, align_bit_pos, target);
    }
    Ok(())
}

/// Cold path performing byte-boundary validation before changing `cursor`'s `bitOrder`.
#[cold]
#[inline(never)]
fn switch_bit_order_at<C: dfdl_io::BitCursor + ?Sized>(
    cursor: &mut C,
    align_bit_pos: usize,
    target: dfdl_io::BitOrder,
) -> DFDLResult<()> {
    check_bit_order_byte_boundary(align_bit_pos)?;
    cursor.set_cursor_bit_order(target);
    Ok(())
}

/// Advances `cursor` forward to the next multiple of `align_bits` (when `align_bits > 1`).
///
/// On `BitReader`, alignment skips input bits; on `BitWriter`, alignment emits `fill_byte` bits.
///
/// # Normative References
/// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Alignment)
#[inline]
pub fn align_cursor_to<C: dfdl_io::BitCursor + ?Sized>(
    cursor: &mut C,
    align_bit_pos: usize,
    align_bits: usize,
    fill_byte: u8,
) -> DFDLResult<()> {
    if align_bits > 1 {
        let rem = align_bit_pos.checked_rem(align_bits).unwrap_or(0);
        if rem != 0 {
            cursor.advance_framing_bits(align_bits.saturating_sub(rem), fill_byte)?;
        }
    }
    Ok(())
}

/// Applies DFDL 1.0 §12.1 left framing in normative order:
/// 1. `leadingSkip` bits (in current `bitOrder`),
/// 2. alignment padding to `align_bits` (re-evaluated after `leadingSkip`),
/// 3. byte-aligned `bitOrder` transition to `target_bit_order` (`AUD-F02`).
///
/// # Normative References
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and framing)
#[inline]
pub fn apply_left_framing_at<C: dfdl_io::BitCursor + ?Sized>(
    cursor: &mut C,
    align_bit_pos: usize,
    leading_skip_bits: usize,
    align_bits: usize,
    target_bit_order: dfdl_io::BitOrder,
    fill_byte: u8,
) -> DFDLResult<()> {
    let mut pos = align_bit_pos;
    if leading_skip_bits > 0 {
        cursor.advance_framing_bits(leading_skip_bits, fill_byte)?;
        pos = pos.saturating_add(leading_skip_bits);
    }
    align_cursor_to(cursor, pos, align_bits, fill_byte)?;
    let post_align_pos = if align_bits > 1 {
        let rem = pos.checked_rem(align_bits).unwrap_or(0);
        if rem != 0 {
            pos.saturating_add(align_bits.saturating_sub(rem))
        } else {
            pos
        }
    } else {
        pos
    };
    ensure_bit_order_at(cursor, post_align_pos, target_bit_order)
}

/// Applies DFDL 1.0 §12.1 left framing from a lowered [`FramingPlan`](dfdl_sir::semantic::FramingPlan),
/// honoring `alignment_kind == Automatic` so manual alignment never skips or pads bits.
#[inline]
pub fn apply_left_framing_plan_at<C: dfdl_io::BitCursor + ?Sized>(
    cursor: &mut C,
    align_bit_pos: usize,
    framing: &dfdl_sir::semantic::FramingPlan,
    fill_byte: u8,
) -> DFDLResult<()> {
    let align_bits = if matches!(
        framing.alignment_kind,
        dfdl_sir::types::AlignmentKind::Automatic
    ) {
        framing.alignment_bits
    } else {
        0
    };
    apply_left_framing_at(
        cursor,
        align_bit_pos,
        framing.leading_skip_bits,
        align_bits,
        framing.bit_order,
        fill_byte,
    )
}

/// Applies `trailingSkip` bits after ensuring the term's `bitOrder` on a byte boundary.
///
/// # Normative References
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (`trailingSkip`)
#[inline]
pub fn apply_trailing_skip_at<C: dfdl_io::BitCursor + ?Sized>(
    cursor: &mut C,
    align_bit_pos: usize,
    trailing_skip_bits: usize,
    target_bit_order: dfdl_io::BitOrder,
    fill_byte: u8,
) -> DFDLResult<()> {
    if trailing_skip_bits > 0 {
        ensure_bit_order_at(cursor, align_bit_pos, target_bit_order)?;
        cursor.advance_framing_bits(trailing_skip_bits, fill_byte)?;
    }
    Ok(())
}

/// Restores `saved` bit order if `cursor`'s current bit order differs and `align_bit_pos` is
/// byte-aligned (DFDL 1.0 §11.4).
#[inline]
pub fn restore_bit_order_if_byte_aligned<C: dfdl_io::BitCursor + ?Sized>(
    cursor: &mut C,
    align_bit_pos: usize,
    saved: dfdl_io::BitOrder,
) {
    if cursor.cursor_bit_order() != saved && align_bit_pos.is_multiple_of(8) {
        cursor.set_cursor_bit_order(saved);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use dfdl_io::{BitOrder, BitReader, BitWriter, ByteOrder, SliceByteSource, VecByteSink};

    #[test]
    fn test_left_framing_aligns_before_bit_order_switch() {
        // Start mid-byte (bit 3) in MSBF; left framing with 8-bit alignment and LSBF target
        // must align to bit 8 first and then switch bitOrder without NotByteAligned.
        let bytes = [0x00u8; 4];
        let mut reader = BitReader::new(
            SliceByteSource::new(&bytes),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        reader.skip_bits(3).unwrap();
        let rpos = reader.position().0;
        apply_left_framing_at(
            &mut reader,
            rpos,
            0,
            8,
            BitOrder::LeastSignificantBitFirst,
            0x00,
        )
        .unwrap();
        assert_eq!(reader.position().0, 8);
        assert_eq!(reader.bit_order(), BitOrder::LeastSignificantBitFirst);

        // Writer symmetry: mid-byte write of 3 bits, then left framing with 2-bit leading skip + 8-bit align + LSBF.
        let mut writer = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        writer.write_bits(0b101, 3).unwrap();
        let wpos = writer.position().0;
        apply_left_framing_at(
            &mut writer,
            wpos,
            2,
            8,
            BitOrder::LeastSignificantBitFirst,
            0x00,
        )
        .unwrap();
        assert_eq!(writer.position().0, 8);
        assert_eq!(writer.bit_order(), BitOrder::LeastSignificantBitFirst);

        // Trailing skip preserves bitOrder check and advances; restore switches back on byte boundary.
        let wpos = writer.position().0;
        apply_trailing_skip_at(
            &mut writer,
            wpos,
            8,
            BitOrder::LeastSignificantBitFirst,
            0xAA,
        )
        .unwrap();
        assert_eq!(writer.position().0, 16);
        let wpos = writer.position().0;
        restore_bit_order_if_byte_aligned(&mut writer, wpos, BitOrder::MostSignificantBitFirst);
        assert_eq!(writer.bit_order(), BitOrder::MostSignificantBitFirst);
        assert_eq!(
            writer.into_sink().into_vec(),
            alloc::vec![0b1010_0000, 0xAA]
        );
    }
}
