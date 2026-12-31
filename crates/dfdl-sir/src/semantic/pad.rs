//! Leaf definitions for pre-parsed and pre-encoded DFDL pad characters.
//!
//! Extracted from `semantic::format` so `semantic::calendar` can reference
//! [`CompiledPadSpec`] and [`CompiledPadEncoding`] without introducing a
//! `calendar <-> format` cycle.

extern crate alloc;
use alloc::boxed::Box;

/// Pre-parsed DFDL pad character specification (`R10`): a decoded Unicode scalar or raw byte (`%#rXX;`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompiledPadSpec {
    /// Single Unicode scalar value (after decoding DFDL character entities such as `%SP;`).
    Char(char),
    /// Single raw byte entity (`%#rXX;`).
    RawByte(u8),
}

impl CompiledPadSpec {
    /// Parses a raw DFDL pad property string into a typed `Char` or `RawByte` specification.
    ///
    /// Fast-paths entity-free strings (e.g. `" "`, `"0"`) without heap allocation.
    #[inline]
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        if !raw.contains('%') {
            return Self::Char(raw.chars().next().unwrap_or(' '));
        }
        if let Some(rb) = dfdl_core::properties::parse_raw_byte_entity(raw) {
            Self::RawByte(rb)
        } else {
            let decoded = dfdl_core::properties::decode_dfdl_character_entities(raw);
            Self::Char(decoded.chars().next().unwrap_or(' '))
        }
    }
}

/// Pre-encoded pad character payload for static character encodings (`Lot S3`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompiledPadEncoding {
    /// Byte-aligned encoded pad character (or single raw byte from `%#rXX;`).
    Bytes(Box<[u8]>),
    /// Sub-byte encoded pad code word (already masked to `char_bits`).
    SubByte(u64),
    /// Deferred SDE or unparse error (e.g. raw-byte pad in UTF-16 or unmappable char under strict policy).
    DeferredError(Box<super::DeferredExprError>),
}
