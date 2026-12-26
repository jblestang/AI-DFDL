//! Byte swap layer extensions (`twoByteSwap`, `fourByteSwap`, `byteSwap`).
//!
//! Reverses the byte order of fixed-width multi-byte words in physical
//! bitstreams during parsing and restores the wire byte order during unparsing,
//! matching Apache Daffodil's byte-swapping layer extensions.
//!
//! # Architecture Role
//!
//! `ByteSwapLayer` implements `dfdl_core::kernel::layer::Layer` for both
//! 16-bit (`SwapWordSize::Two`) and 32-bit (`SwapWordSize::Four`) word widths.
//! During parsing it produces a `LayerParseInput::Transformed` buffer so the
//! inner DFDL sequence parses logical byte-ordered data; during unparsing it
//! mutates the serialized sequence buffer in place before emission.
//!
//! # Key Invariants
//!
//! - **Involution**: swapping 2-byte pairs or 4-byte quads is self-inverse, so
//!   the exact same permutation restores wire order on unparse.
//! - **Trailing partial words**: when `requireLengthInWholeWords` is unset or
//!   false, trailing bytes shorter than `word_size` are left untouched in place;
//!   when set to `"yes"` or `"true"` (case-insensitive), non-multiple lengths
//!   fail with a parse or unparse error.
//! - **Allocation safety**: compatible with `#![no_std]` (`alloc`) using
//!   `try_reserve_exact` to surface out-of-memory conditions as
//!   `DFDLErrorKind::ImplementationLimit`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::kernel::layer::{Layer, LayerParseContext, LayerParseInput, LayerUnparseContext};

/// Swaps adjacent byte pairs (16-bit word byte swap) in place.
///
/// Transforms each consecutive 2-byte pair `[b0, b1]` into `[b1, b0]`.
/// Because 2-byte swapping is an involution, applying this function twice
/// restores the original byte slice.
///
/// # Arguments
///
/// * `bytes` - Mutable byte slice to swap in place. If `bytes.len()` is odd,
///   the final trailing byte has no pair and is left unmodified.
pub fn swap_two_bytes(bytes: &mut [u8]) {
    // Index of the first byte in the current 2-byte word.
    let mut i = 0usize;
    // Process only complete 2-byte pairs; any trailing odd byte stays in place.
    while i.saturating_add(1) < bytes.len() {
        bytes.swap(i, i.saturating_add(1));
        i = i.saturating_add(2);
    }
}

/// Swaps 4-byte quads (32-bit word byte swap) in place.
///
/// Reverses each consecutive 4-byte block `[b0, b1, b2, b3]` into
/// `[b3, b2, b1, b0]`. Because 4-byte reversal is an involution, applying this
/// function twice restores the original byte slice.
///
/// # Arguments
///
/// * `bytes` - Mutable byte slice to swap in place. Any trailing remainder of
///   1 to 3 bytes (`bytes.len() % 4 != 0`) is left unmodified.
pub fn swap_four_bytes(bytes: &mut [u8]) {
    // Index of the first byte in the current 4-byte quad.
    let mut i = 0usize;
    // Process only complete 4-byte blocks; trailing 1..=3 bytes stay in place.
    while i.saturating_add(3) < bytes.len() {
        // Swap outer bytes (0 <-> 3) and inner bytes (1 <-> 2) to reverse the quad.
        bytes.swap(i, i.saturating_add(3));
        bytes.swap(i.saturating_add(1), i.saturating_add(2));
        i = i.saturating_add(4);
    }
}

/// Word size supported by [`ByteSwapLayer`].
///
/// Enum discriminants correspond directly to the word width in bytes (`2` or
/// `4`), allowing zero-cost conversion via [`SwapWordSize::bytes`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwapWordSize {
    /// 2-byte (16-bit) word byte swap (`twoByteSwap` / `byteSwap`).
    Two = 2,
    /// 4-byte (32-bit) word byte swap (`fourByteSwap`).
    Four = 4,
}

impl SwapWordSize {
    /// Returns the number of bytes per swapped word (`2` or `4`).
    ///
    /// # Returns
    ///
    /// `2` for [`SwapWordSize::Two`] or `4` for [`SwapWordSize::Four`].
    #[inline]
    #[must_use]
    pub const fn bytes(self) -> usize {
        self as usize
    }
}

/// Layer implementation for 2-byte and 4-byte endianness swapping.
///
/// Handles the Daffodil `twoByteSwap` (aliased as `byteSwap`) and
/// `fourByteSwap` layers. Both parsing and unparsing consult the optional
/// `requireLengthInWholeWords` DFDL variable to decide whether non-multiple
/// buffer lengths are rejected or preserved with trailing unswapped bytes.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
pub struct ByteSwapLayer {
    /// Word width swapped per block (`SwapWordSize::Two` or `SwapWordSize::Four`).
    pub word_size: SwapWordSize,
}

impl Layer for ByteSwapLayer {
    /// Returns the canonical Daffodil layer name (`"twoByteSwap"` or `"fourByteSwap"`).
    fn name(&self) -> &'static str {
        match self.word_size {
            SwapWordSize::Four => "fourByteSwap",
            SwapWordSize::Two => "twoByteSwap",
        }
    }

    /// Matches unqualified or namespace-prefixed layer names case-insensitively.
    ///
    /// `SwapWordSize::Two` accepts both `"twoByteSwap"` and its legacy alias
    /// `"byteSwap"`; `SwapWordSize::Four` accepts `"fourByteSwap"`.
    fn matches_name(&self, name: &str) -> bool {
        // Strip any XML namespace prefix (e.g. `dfdlx:twoByteSwap` -> `twoByteSwap`).
        let clean = name.split(':').next_back().unwrap_or(name);
        match self.word_size {
            SwapWordSize::Four => clean.eq_ignore_ascii_case("fourbyteswap"),
            SwapWordSize::Two => {
                clean.eq_ignore_ascii_case("twobyteswap") || clean.eq_ignore_ascii_case("byteswap")
            }
        }
    }

    /// Swaps physical input bytes into logical byte order for the inner sequence.
    ///
    /// Checks `requireLengthInWholeWords`, allocates a transformed buffer with
    /// `try_reserve_exact`, applies [`swap_two_bytes`] or [`swap_four_bytes`],
    /// and reports `orig_consumed_bytes: Some(raw_bytes.len())`.
    ///
    /// # Errors
    ///
    /// - Returns `DFDLErrorKind::Parse` (with `DFDLErrorCode::TwoByteSwapOddLength`
    ///   for 2-byte mode) if `requireLengthInWholeWords` is `"yes"`/`"true"` and
    ///   `raw_bytes.len()` is not a multiple of `word_size`.
    /// - Returns `DFDLErrorKind::ImplementationLimit` if buffer allocation fails.
    fn parse_wrap(
        &self,
        raw_bytes: &[u8],
        ctx: &mut LayerParseContext<'_>,
    ) -> DFDLResult<LayerParseInput> {
        /// Maximum parse buffer size allowed for a single `byteSwap` layer (64 MiB, `AUD-M13`).
        const MAX_BYTESWAP_LAYER_LEN: usize = 64 * 1024 * 1024;
        if raw_bytes.len() > MAX_BYTESWAP_LAYER_LEN {
            return Err(DFDLError::new(
                DFDLErrorKind::ImplementationLimit,
                &alloc::format!(
                    "Implementation Limit: byteSwap input length {} exceeds maximum layer buffer size ({MAX_BYTESWAP_LAYER_LEN})",
                    raw_bytes.len()
                ),
            ));
        }
        // Read the optional whole-word enforcement variable using validated lookup so
        // declared-but-undefined variables surface as schema errors and valid reads
        // record the `VariableRead` transition required by DFDL §7.7.
        let req_words = ctx
            .variable_map
            .read_variable_opt("requireLengthInWholeWords", true)?
            .is_some_and(|v| match v {
                dfdl_core::infoset::value::DfdlValue::Boolean(b) => b,
                dfdl_core::infoset::value::DfdlValue::String(s) => {
                    s.eq_ignore_ascii_case("yes") || s.eq_ignore_ascii_case("true")
                }
                _ => false,
            });

        // Reject input lengths that are not whole-word multiples when required.
        let word_bytes = self.word_size.bytes();
        if req_words && !raw_bytes.len().is_multiple_of(word_bytes) {
            let msg = alloc::format!(
                "Parse Error: Data length is not a multiple of {} for {} layer",
                word_bytes,
                self.name()
            );
            let mut err = DFDLError::new(DFDLErrorKind::Parse, &msg);
            // Attach the Daffodil-compatible diagnostic code for odd-length 2-byte swaps.
            if self.word_size == SwapWordSize::Two {
                err = err.with_code(dfdl_core::DFDLErrorCode::TwoByteSwapOddLength);
            }
            return Err(err);
        }

        // Allocate the transformed stream buffer fallibly to respect no_std limits.
        let mut swapped = Vec::new();
        swapped.try_reserve_exact(raw_bytes.len()).map_err(|_| {
            DFDLError::new_static(
                DFDLErrorKind::ImplementationLimit,
                "Implementation Limit: Memory allocation failed for ByteSwapLayer",
            )
        })?;
        swapped.extend_from_slice(raw_bytes);
        // Perform the word-width swap on the copied buffer.
        match self.word_size {
            SwapWordSize::Four => swap_four_bytes(&mut swapped),
            SwapWordSize::Two => swap_two_bytes(&mut swapped),
        }

        // Return the full swapped buffer; no per-byte offset map is needed because
        // swapping preserves total byte length 1:1.
        Ok(LayerParseInput::Transformed {
            data: swapped,
            orig_byte_offsets: None,
            orig_consumed_bytes: Some(raw_bytes.len()),
            data_bit_limit: None,
        })
    }

    /// Swaps the unparsed sequence buffer back into wire byte order in place.
    ///
    /// Validates `requireLengthInWholeWords` before mutating `buffer`, then
    /// applies [`swap_two_bytes`] or [`swap_four_bytes`] directly on `buffer`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Unparse` (with `DFDLErrorCode::TwoByteSwapOddLength`
    /// for 2-byte mode) if `requireLengthInWholeWords` is `"yes"`/`"true"` and
    /// `buffer.len()` is not a multiple of `word_size`.
    fn unparse_transform(
        &self,
        buffer: &mut Vec<u8>,
        ctx: &mut LayerUnparseContext<'_>,
    ) -> DFDLResult<()> {
        /// Maximum buffer size allowed for a single `byteSwap` layer (64 MiB, `AUD-M13`).
        const MAX_BYTESWAP_LAYER_LEN: usize = 64 * 1024 * 1024;
        if buffer.len() > MAX_BYTESWAP_LAYER_LEN {
            return Err(DFDLError::new(
                DFDLErrorKind::ImplementationLimit,
                &alloc::format!(
                    "Implementation Limit: byteSwap buffer length {} exceeds maximum layer buffer size ({MAX_BYTESWAP_LAYER_LEN})",
                    buffer.len()
                ),
            ));
        }
        // Read the optional whole-word enforcement variable using validated lookup so
        // declared-but-undefined variables surface as schema errors and valid reads
        // record the `VariableRead` transition required by DFDL §7.7.
        let req_words = ctx
            .variable_map
            .read_variable_opt("requireLengthInWholeWords", false)?
            .is_some_and(|v| match v {
                dfdl_core::infoset::value::DfdlValue::Boolean(b) => b,
                dfdl_core::infoset::value::DfdlValue::String(s) => {
                    s.eq_ignore_ascii_case("yes") || s.eq_ignore_ascii_case("true")
                }
                _ => false,
            });

        // Validate whole-word length before permuting any bytes in `buffer`.
        let word_bytes = self.word_size.bytes();
        if req_words && !buffer.len().is_multiple_of(word_bytes) {
            let msg = alloc::format!(
                "Unparse Error: not a multiple of {} for {} layer",
                word_bytes,
                self.name()
            );
            let mut err = DFDLError::new(DFDLErrorKind::Unparse, &msg);
            // Attach the Daffodil-compatible diagnostic code for odd-length 2-byte swaps.
            if self.word_size == SwapWordSize::Two {
                err = err.with_code(dfdl_core::DFDLErrorCode::TwoByteSwapOddLength);
            }
            return Err(err);
        }

        // Permute the buffered bytes in place back to physical wire order.
        match self.word_size {
            SwapWordSize::Four => swap_four_bytes(buffer),
            SwapWordSize::Two => swap_two_bytes(buffer),
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dfdl_core::expr::variables::{VariableDirection, VariableMap};
    use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
    use dfdl_core::types::QName;

    /// Verifies that `ByteSwapLayer` enforces validated variable reads for
    /// `requireLengthInWholeWords` during both parsing and unparsing:
    /// - Declared-but-undefined variable raises a `SchemaDefinition` error.
    /// - Defined `"yes"` transitions variable state to `Read` (rejecting subsequent `set_variable`)
    ///   and rejects odd byte lengths.
    /// - Defined `"no"` transitions variable state to `Read` and permits odd byte lengths.
    #[test]
    fn test_byteswap_validates_require_length_in_whole_words() {
        let layer = ByteSwapLayer {
            word_size: SwapWordSize::Two,
        };
        let qn = QName::local("requireLengthInWholeWords");

        // Case 1: Declared but undefined variable must fail on both parse and unparse.
        let mut undef_map = VariableMap::new();
        undef_map.define_variable_full(
            qn.clone(),
            DfdlSimpleType::String,
            None,
            VariableDirection::Both,
            false,
        );
        let mut p_ctx = LayerParseContext {
            variable_map: &mut undef_map,
            bit_limit: None,
            current_position: 0,
        };
        assert_eq!(
            layer.parse_wrap(&[1, 2], &mut p_ctx).err().map(|e| e.kind),
            Some(DFDLErrorKind::SchemaDefinition)
        );
        let mut buf = alloc::vec![1, 2];
        let mut u_ctx = LayerUnparseContext {
            variable_map: &mut undef_map,
            bit_length: 16,
        };
        assert_eq!(
            layer
                .unparse_transform(&mut buf, &mut u_ctx)
                .err()
                .map(|e| e.kind),
            Some(DFDLErrorKind::SchemaDefinition)
        );

        // Case 2: Defined `"yes"` rejects odd byte count and locks variable as `Read`.
        let mut yes_map = VariableMap::new();
        yes_map.define_variable_full(
            qn.clone(),
            DfdlSimpleType::String,
            Some(DfdlValue::String(alloc::string::String::from("yes"))),
            VariableDirection::Both,
            false,
        );
        let mut p_ctx = LayerParseContext {
            variable_map: &mut yes_map,
            bit_limit: None,
            current_position: 0,
        };
        assert_eq!(
            layer
                .parse_wrap(&[1, 2, 3], &mut p_ctx)
                .err()
                .map(|e| e.kind),
            Some(DFDLErrorKind::Parse)
        );
        // Attempting to mutate the variable after reading must fail per DFDL §7.7.
        assert!(yes_map
            .set_variable(&qn, DfdlValue::String(alloc::string::String::from("no")),)
            .is_err());

        // Case 3: Defined `"no"` accepts odd byte count and locks variable as `Read`.
        let mut no_map = VariableMap::new();
        no_map.define_variable_full(
            qn.clone(),
            DfdlSimpleType::String,
            Some(DfdlValue::String(alloc::string::String::from("no"))),
            VariableDirection::Both,
            false,
        );
        let mut u_ctx = LayerUnparseContext {
            variable_map: &mut no_map,
            bit_length: 24,
        };
        let mut odd_buf = alloc::vec![0x11, 0x22, 0x33];
        assert!(layer.unparse_transform(&mut odd_buf, &mut u_ctx).is_ok());
        assert_eq!(odd_buf, alloc::vec![0x22, 0x11, 0x33]);
        assert!(no_map
            .set_variable(&qn, DfdlValue::String(alloc::string::String::from("yes")),)
            .is_err());
    }
}
