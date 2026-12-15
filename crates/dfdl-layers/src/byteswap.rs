//! Byte swap layer extensions (`twoByteSwap`, `fourByteSwap`, `byteSwap`).
//!
//! Reverses the byte order of multi-byte words in physical bitstreams
//! according to Daffodil layer specifications.
//!
//! Normative reference: [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139), [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143), [Apache Daffodil Layers](https://daffodil.apache.org/layers/).

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::kernel::layer::{Layer, LayerParseContext, LayerParseInput, LayerUnparseContext};

/// Swaps adjacent byte pairs (16-bit word byte swap) in place.
pub fn swap_two_bytes(bytes: &mut [u8]) {
    let mut i = 0usize;
    while i.saturating_add(1) < bytes.len() {
        bytes.swap(i, i.saturating_add(1));
        i = i.saturating_add(2);
    }
}

/// Swaps 4-byte quads (32-bit word byte swap) in place.
pub fn swap_four_bytes(bytes: &mut [u8]) {
    let mut i = 0usize;
    while i.saturating_add(3) < bytes.len() {
        bytes.swap(i, i.saturating_add(3));
        bytes.swap(i.saturating_add(1), i.saturating_add(2));
        i = i.saturating_add(4);
    }
}

/// Word size supported by [`ByteSwapLayer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwapWordSize {
    /// 2-byte (16-bit) word byte swap (`twoByteSwap` / `byteSwap`).
    Two = 2,
    /// 4-byte (32-bit) word byte swap (`fourByteSwap`).
    Four = 4,
}

impl SwapWordSize {
    /// Returns the number of bytes per swapped word (`2` or `4`).
    #[inline]
    #[must_use]
    pub const fn bytes(self) -> usize {
        self as usize
    }
}

/// Layer implementation for 2-byte and 4-byte endianness swapping.
pub struct ByteSwapLayer {
    /// Word width swapped per block (`SwapWordSize::Two` or `SwapWordSize::Four`).
    pub word_size: SwapWordSize,
}

impl Layer for ByteSwapLayer {
    fn name(&self) -> &'static str {
        match self.word_size {
            SwapWordSize::Four => "fourByteSwap",
            SwapWordSize::Two => "twoByteSwap",
        }
    }

    fn matches_name(&self, name: &str) -> bool {
        let clean = name.split(':').next_back().unwrap_or(name);
        match self.word_size {
            SwapWordSize::Four => clean.eq_ignore_ascii_case("fourbyteswap"),
            SwapWordSize::Two => {
                clean.eq_ignore_ascii_case("twobyteswap") || clean.eq_ignore_ascii_case("byteswap")
            }
        }
    }

    fn parse_wrap(
        &self,
        raw_bytes: &[u8],
        ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        let req_words = ctx
            .variable_map
            .get_variable("requireLengthInWholeWords")
            .is_some_and(|v| match v {
                dfdl_core::infoset::value::DfdlValue::String(s) => {
                    s.eq_ignore_ascii_case("yes") || s.eq_ignore_ascii_case("true")
                }
                _ => false,
            });

        let word_bytes = self.word_size.bytes();
        if req_words && !raw_bytes.len().is_multiple_of(word_bytes) {
            let msg = alloc::format!(
                "Parse Error: Data length is not a multiple of {} for {} layer",
                word_bytes,
                self.name()
            );
            let mut err = DFDLError::new(DFDLErrorKind::Parse, &msg);
            if self.word_size == SwapWordSize::Two {
                err = err.with_code(dfdl_core::DFDLErrorCode::TwoByteSwapOddLength);
            }
            return Err(err);
        }

        let mut swapped = Vec::new();
        swapped.try_reserve_exact(raw_bytes.len()).map_err(|_| {
            DFDLError::new_static(
                DFDLErrorKind::ImplementationLimit,
                "Implementation Limit: Memory allocation failed for ByteSwapLayer",
            )
        })?;
        swapped.extend_from_slice(raw_bytes);
        match self.word_size {
            SwapWordSize::Four => swap_four_bytes(&mut swapped),
            SwapWordSize::Two => swap_two_bytes(&mut swapped),
        }

        Ok(LayerParseInput::Transformed {
            data: swapped,
            orig_byte_offsets: None,
            orig_consumed_bytes: Some(raw_bytes.len()),
            data_bit_limit: None,
        })
    }

    fn unparse_transform(
        &self,
        buffer: &mut Vec<u8>,
        ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        let req_words = ctx
            .variable_map
            .get_variable("requireLengthInWholeWords")
            .is_some_and(|v| match v {
                dfdl_core::infoset::value::DfdlValue::String(s) => {
                    s.eq_ignore_ascii_case("yes") || s.eq_ignore_ascii_case("true")
                }
                _ => false,
            });

        let word_bytes = self.word_size.bytes();
        if req_words && !buffer.len().is_multiple_of(word_bytes) {
            let msg = alloc::format!(
                "Unparse Error: not a multiple of {} for {} layer",
                word_bytes,
                self.name()
            );
            let mut err = DFDLError::new(DFDLErrorKind::Unparse, &msg);
            if self.word_size == SwapWordSize::Two {
                err = err.with_code(dfdl_core::DFDLErrorCode::TwoByteSwapOddLength);
            }
            return Err(err);
        }

        match self.word_size {
            SwapWordSize::Four => swap_four_bytes(buffer),
            SwapWordSize::Two => swap_two_bytes(buffer),
        }

        Ok(())
    }
}
