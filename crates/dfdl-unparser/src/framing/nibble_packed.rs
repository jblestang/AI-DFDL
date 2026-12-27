//! Nibble-packed (Packed Decimal, BCD, IBM 4690) framing helper for unparsing.

use crate::UnparserEngine;
use dfdl_core::error::{DFDLErrorKind, DFDLResult};
use dfdl_kernel::shared::nibble::{write_nibble_packed_bytes_to_writer, NibbleRep};

impl<'a> UnparserEngine<'a> {
    /// Writes packed/BCD/IBM4690 bytes with exact 4-bit nibble or 8-bit byte framing.
    #[inline]
    pub(crate) fn write_nibble_packed_bytes(
        &mut self,
        bytes: &[u8],
        rep: NibbleRep,
        requested_bits_opt: Option<usize>,
        len_err_kind: DFDLErrorKind,
    ) -> DFDLResult<()> {
        write_nibble_packed_bytes_to_writer(
            self.writer,
            bytes,
            rep,
            requested_bits_opt,
            len_err_kind,
        )
    }
}
