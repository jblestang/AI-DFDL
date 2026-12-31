//! Nibble-packed (Packed Decimal, BCD, IBM 4690) framing helper for unparsing.

use dfdl_core::error::{DFDLErrorKind, DFDLResult};
use dfdl_core::io::bitstream::BitWriter;
use dfdl_core::io::traits::ByteSink;
use dfdl_kernel::shared::nibble::{write_nibble_packed_bytes_to_writer, NibbleRep};

/// Writes packed/BCD/IBM4690 bytes with exact 4-bit nibble or 8-bit byte framing.
#[inline]
pub(crate) fn write_nibble_packed_bytes<BS: ByteSink + ?Sized>(
    writer: &mut BitWriter<BS>,
    bytes: &[u8],
    rep: NibbleRep,
    requested_bits_opt: Option<usize>,
    len_err_kind: DFDLErrorKind,
) -> DFDLResult<()> {
    write_nibble_packed_bytes_to_writer(writer, bytes, rep, requested_bits_opt, len_err_kind)
}
