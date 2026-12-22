//! Recursive parsing of `dfdl:lengthKind="prefixed"` (`dfdl:prefixLengthType`) descriptors.
//!
//! This module decodes length prefixes for both text and binary element representations,
//! including arbitrarily nested chains where a `dfdl:prefixLengthType` itself specifies
//! `dfdl:lengthKind="prefixed"`.
//!
//! # Architecture
//!
//! Invoked from `ParserEngine::evaluate_length_property_slow` in `checks/length.rs` when a term's
//! resolved `LengthKind` is `LengthKind::Prefixed`. Unlike lookahead-based `lengthPattern`
//! evaluation, prefix parsing advances `self.reader` directly past the prefix field (and any
//! nested prefix fields) before the enclosing element's content is parsed.
//!
//! This module extends `ParserEngine<'a>` in a `no_std` + `alloc` context: all temporary byte
//! buffers allocate via `try_push` so oversized or adversarial inputs never panic on OOM. The
//! module exposes `PrefixLengthReadReq<'a>` and `ParserEngine::read_prefix_length_desc` at
//! `pub(super)` visibility for `element::checks`.
//!
//! # Specification Semantics
//!
//! Under [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154), an element with
//! `dfdl:lengthKind="prefixed"` stores its length immediately before its content using a named
//! `dfdl:prefixLengthType` simpleType. That prefix simpleType carries its own representation
//! (`text` or `binary`), encoding, byte/bit order, padding/pattern, and binary number format,
//! inheriting unresolved framing defaults from the enclosing `SemanticTerm`.
//!
//! When a `dfdl:prefixLengthType` itself has `dfdl:lengthKind="prefixed"`, prefixes form a chain
//! where each inner prefix specifies the length of its outer prefix in the outer descriptor's
//! `lengthUnits`. When `dfdl:prefixIncludesPrefixLength="yes"` is set on a consumer, the consumer's
//! raw decoded length includes the prefix's own consumed bits (or characters), which must be
//! subtracted in the consumer's `lengthUnits` and encoding.
//!
//! # Data Flow
//!
//! ```text
//! evaluate_length_property_slow (checks/length.rs)
//!   └─▶ read_prefix_length_desc(req)
//!         ├─ if desc.nested.is_some() ─▶ recurse for outer bit width
//!         ├─ align_mandatory_text / scoped desc.bit_order switch
//!         ├─ if desc.is_text()  ─▶ read_text_prefix_length(...)
//!         └─ else               ─▶ read_binary_prefix_length(...)
//!         ├─ enforce minInclusive / maxInclusive facets
//!         └─ if include_prefix_len ─▶ adjust_prefix_includes_length(...)
//! ```
//!
//! # Key Invariants
//!
//! - **Scoped bit order**: If a `PrefixLengthDescriptor` overrides `dfdl:bitOrder`, the previous
//!   bit order is saved and restored after the prefix read (and on byte-aligned errors).
//! - **Mandatory text alignment**: Text prefixes honour `AlignmentKind::Automatic` (aligning to
//!   the encoding's mandatory alignment) or `AlignmentKind::Manual` (asserting alignment).
//! - **Non-negativity & facet checks**: Negative decoded lengths and
//!   `dfdl:prefixIncludesPrefixLength="yes"` underflows raise `DFDLErrorKind::SchemaDefinition`.
//!   `xs:minInclusive` / `xs:maxInclusive` violations raise `DFDLErrorKind::Parse`.
//! - **Addressability & buffer bounds**: Prefix integers exceeding `usize` or binary prefixes wider
//!   than 8192 bits (1024 bytes) raise `DFDLErrorKind::ImplementationLimit`.
//! - **Unit & encoding propagation**: Recursive calls forward the current level's `length_units`
//!   and resolved `eff_enc` as `parent_units` / `parent_encoding` so multi-level
//!   `dfdl:prefixIncludesPrefixLength="yes"` subtracts in the consumer's exact units.
//!
//! # Error Classification
//!
//! - `DFDLErrorKind::Parse`: Input truncation, manual alignment mismatch, malformed character
//!   sequences under `dfdl:encodingErrorPolicy="error"`, invalid BCD nibbles (`0xA..=0xF`),
//!   unparseable text digits, or `xs:minInclusive` / `xs:maxInclusive` facet violations.
//! - `DFDLErrorKind::SchemaDefinition`: Runtime Schema Definition Errors (SDE) mandated by
//!   [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154), including negative
//!   decoded prefix integers, non-byte/non-char-aligned prefix widths under
//!   `dfdl:prefixIncludesPrefixLength="yes"`, and negative lengths after prefix subtraction.
//! - `DFDLErrorKind::ImplementationLimit`: Binary prefix widths exceeding 8192 bits (1024 bytes)
//!   or decoded prefix values exceeding `usize::MAX`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — Prefixed length kind
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Alignment and bit/byte order
//! - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) — Encoding and error policies
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — Text padding and fill bytes
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) — Text number representations
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) — Binary number representations
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) — Simple type facet constraints

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use super::super::super::ParserEngine;
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::InfosetBuilder;
use dfdl_core::io::traits::ByteOrder;
use dfdl_core::schema::semantic::{PrefixLengthDescriptor, SemanticTerm};
use dfdl_core::schema::types::{
    AlignmentKind, BinaryNumberRep, LengthUnits, TextJustification, TextNumberCheckPolicy,
    TextPadKind, TextTrimKind, Utf16Width,
};
use dfdl_core::util::try_push;

/// Request parameters for recursive `dfdl:prefixLengthType` decoding.
///
/// Bundles the prefix type descriptor together with the enclosing `SemanticTerm` and parent
/// framing context so nested prefixes can resolve inherited encoding/byte-order defaults and
/// adjust for `dfdl:prefixIncludesPrefixLength="yes"` in the parent's `LengthUnits`.
///
/// Across recursive calls, lifetime `'a` borrows immutable schema/term metadata while
/// `parent_units` and `parent_encoding` shift at each level to match the immediate outer
/// consumer of the prefix value.
pub(super) struct PrefixLengthReadReq<'a> {
    /// Compiled descriptor of the `dfdl:prefixLengthType` simple type currently being parsed.
    pub(super) desc: &'a PrefixLengthDescriptor,
    /// Enclosing `SemanticTerm` whose framing and format properties provide fallback defaults.
    pub(super) term: &'a SemanticTerm,
    /// Optional local/QName of the enclosing element for diagnostic error messages.
    pub(super) elem_name: Option<&'a str>,
    /// Whether `desc`'s decoded value includes its own prefix length (`dfdl:prefixIncludesPrefixLength`).
    /// When `true`, `read_prefix_length_desc` subtracts the consumed prefix length in `parent_units`.
    pub(super) include_prefix_len: bool,
    /// Length units (`Bits`, `Bytes`, or `Characters`) expected by the immediate parent consumer.
    /// Used by `adjust_prefix_includes_length` to convert consumed prefix bits/chars.
    pub(super) parent_units: LengthUnits,
    /// Effective character encoding of the immediate parent consumer, used to track character counts
    /// and determine whether `total_consumed_chars` remains valid across nested levels.
    pub(super) parent_encoding: &'a dfdl_core::encoding::EncodingKind,
    /// Active `InfosetBuilder` threaded through from the element parser check layer.
    pub(super) builder: &'a InfosetBuilder,
}

impl<'a> ParserEngine<'a> {
    /// Reads an exact nibble-aligned byte buffer for packed, BCD, or IBM 4690 binary prefixes.
    ///
    /// Packed decimal (`min_bits = 8`, `odd_nibble_pad = 0x00`), BCD (`min_bits = 4`,
    /// `odd_nibble_pad = 0x00`), and IBM 4690 packed (`min_bits = 4`, `odd_nibble_pad = 0x0F`)
    /// all store one decimal digit (or sign) per 4-bit nibble in big-endian byte order. When
    /// `bits` is an odd multiple of 4 (`bits % 8 == 4`), the leading 4 bits from the stream
    /// occupy the low nibble of byte 0 and `odd_nibble_pad` fills its high nibble so downstream
    /// byte-slice decoders see an even number of nibbles.
    ///
    /// # Arguments
    ///
    /// - `bits`: Exact bit width of the prefix field (must be `>= min_bits` and a multiple of 4).
    /// - `min_bits`: Format minimum bit width (`8` for packed decimal, `4` for BCD/IBM 4690).
    /// - `odd_nibble_pad`: Pad nibble (`0x00` or `0x0F`) placed into bits `7..4` of byte 0 when
    ///   `bits % 8 == 4`.
    ///
    /// # Returns
    ///
    /// A big-endian `Vec<u8>` ready for packed/BCD/IBM4690 nibble decoders.
    ///
    /// # Errors
    ///
    /// - `DFDLErrorKind::Parse` if `bits < min_bits`, `bits` is not a multiple of 4, or the
    ///   reader has fewer than `bits` available bits.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
    fn read_exact_prefix_nibble_bytes(
        &mut self,
        bits: usize,
        min_bits: usize,
        odd_nibble_pad: u8,
    ) -> DFDLResult<Vec<u8>> {
        // Packed/BCD/IBM4690 formats encode digits/signs in 4-bit nibbles and require a minimum width
        // (8 bits for packed decimal so at least one digit + sign nibble fits; 4 bits for BCD/IBM4690).
        if bits < min_bits || !bits.is_multiple_of(4) {
            return Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!(
                    "Parse Error: Prefix length ({} bits) must be at least {} bits and a multiple of 4 for packed binary formats",
                    bits, min_bits
                ),
            ));
        }
        // Fail fast with standard insufficient-bits diagnostics before mutating the reader cursor.
        if self.reader.available_bits() < bits {
            return Err(self.reader.insufficient_bits_err(bits));
        }
        // Extract the high-nibble remainder (`0` or `4` bits) and the count of trailing whole bytes.
        let rem8 = bits % 8;
        let full_bytes = bits / 8;
        // Allocate with fallible `try_push` so OOM never panics on adversarial prefix widths.
        let mut bytes = Vec::new();
        // If total width has an odd nibble (`bits % 8 == 4`), place `odd_nibble_pad` in the
        // high nibble (bits 7..4) and the first stream nibble in the low nibble (bits 3..0).
        if rem8 == 4 {
            // Read the leading 4-bit nibble in the active reader bit order and mask both nibbles
            // to `0x0F` so upper bits cannot bleed across nibbles.
            let first_nibble = self.read_binary_bits(4)? as u8;
            try_push(
                &mut bytes,
                ((odd_nibble_pad & 0x0F) << 4) | (first_nibble & 0x0F),
            )?;
        }
        // Read the remaining whole bytes in big-endian stream order.
        for _ in 0..full_bytes {
            // Consume one octet at a time; `available_bits() >= bits` was already verified above.
            let b = self.read_binary_bits(8)? as u8;
            try_push(&mut bytes, b)?;
        }
        Ok(bytes)
    }

    /// Recursively parses a `dfdl:prefixLengthType` descriptor and returns its effective length.
    ///
    /// Resolves any nested `dfdl:prefixLengthType` chain first to determine the bit width of the
    /// outer prefix, aligns and switches bit order if required, dispatches to text or binary
    /// prefix decoding, enforces `minInclusive`/`maxInclusive` facets, and optionally subtracts
    /// the consumed prefix length when `dfdl:prefixIncludesPrefixLength="yes"`.
    ///
    /// # Arguments
    ///
    /// - `req`: Prefix read request describing the current prefix descriptor and parent context.
    ///
    /// # Returns
    ///
    /// A tuple `(effective_len, total_consumed_bits, total_consumed_chars)`:
    /// - `effective_len`: Decoded length in `parent_units` (adjusted when `include_prefix_len` is `true`).
    /// - `total_consumed_bits`: Total bits consumed across `desc` and all nested prefix levels.
    /// - `total_consumed_chars`: `Some(chars)` when every prefix level shares `parent_encoding` and
    ///   reports an exact decoded character count; `None` otherwise.
    ///
    /// # Errors
    ///
    /// - `DFDLErrorKind::Parse` for truncated input, malformed text/BCD digits, or facet failures.
    /// - `DFDLErrorKind::SchemaDefinition` for negative lengths, non-aligned `Bytes`/`Characters`
    ///   prefix subtraction, or underflow after `dfdl:prefixIncludesPrefixLength` adjustment.
    /// - `DFDLErrorKind::ImplementationLimit` if the decoded length exceeds `usize` or 8192 bits.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154)
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
    pub(super) fn read_prefix_length_desc(
        &mut self,
        req: &PrefixLengthReadReq<'_>,
    ) -> DFDLResult<(usize, usize, Option<usize>)> {
        // Unpack request fields for concise use across nested and outer decoding stages.
        // Bind request parameters locally; `include_prefix_len`, `parent_units`, and
        // `parent_encoding` apply to the *current* descriptor's return value (nested levels
        // receive `desc`'s own `prefix_includes_prefix_length`, `length_units`, and `eff_enc`).
        let desc = req.desc;
        let term = req.term;
        let elem_name = req.elem_name;
        let include_prefix_len = req.include_prefix_len;
        let parent_units = req.parent_units;
        let parent_encoding = req.parent_encoding;
        // `_builder` is reserved in `PrefixLengthReadReq` for future diagnostic/infoset hooks.
        let _builder = req.builder;
        // Determine text vs binary representation once; this controls mandatory alignment and dispatch.
        let is_text = desc.is_text();
        // Inherit effective encoding and byte order from the enclosing term when the prefix simpleType
        // does not specify its own explicit override (`None`).
        let eff_enc = *desc
            .encoding
            .as_ref()
            .unwrap_or_else(|| self.eff_encoding_ref_sir(term));
        let eff_bo = desc
            .byte_order
            .unwrap_or_else(|| self.eff_byte_order_sir(term));
        // If this prefix type is itself `dfdl:lengthKind="prefixed"`, decode its nested prefix first
        // to obtain the outer prefix's bit width (`bits`), total prior bits, and prior char count.
        let (bits, nested_consumed_bits, nested_consumed_chars) =
            if let Some(ref nested) = desc.nested {
                // Pass `desc`'s own `prefix_includes_prefix_length`, `length_units`, and `eff_enc`
                // as the parent context for the inner prefix level (the inner prefix describes the
                // outer prefix, not the enclosing element payload).
                let nested_req = PrefixLengthReadReq {
                    desc: nested,
                    term,
                    elem_name,
                    include_prefix_len: desc.prefix_includes_prefix_length,
                    parent_units: desc.length_units,
                    parent_encoding: &eff_enc,
                    builder: _builder,
                };
                let (n_val, n_consumed, n_chars) = self.read_prefix_length_desc(&nested_req)?;
                // Convert nested decoded length from `desc.length_units` into bits for the outer reader.
                // For variable-width UTF-8/UTF-16 with `LengthUnits::Characters`, `encoding_char_width_bits`
                // returns nominal 8/16 bits so `read_text_prefix_length` recovers `target_chars = bits / 8`
                // or `bits / 16`. `saturating_mul` prevents wraparound before bounds checks fire.
                let outer_bits = match desc.length_units {
                    LengthUnits::Bits => n_val,
                    LengthUnits::Bytes => n_val.saturating_mul(8),
                    LengthUnits::Characters => n_val
                        .saturating_mul(dfdl_core::encoding::encoding_char_width_bits(eff_enc)),
                };
                (outer_bits, n_consumed, n_chars)
            } else {
                // Leaf prefix: use explicit or built-in type width for `eff_enc`; zero prior bits/chars.
                (desc.prefix_bits_for_encoding(&eff_enc), 0, Some(0))
            };

        // Under `AlignmentKind::Automatic`, advance to `eff_enc`'s mandatory text alignment before
        // switching bit order or recording `outer_start_bit`. (`AlignmentKind::Manual` asserts inside
        // `read_text_prefix_length` instead of auto-aligning.)
        if is_text && term.framing.alignment_kind == AlignmentKind::Automatic {
            self.align_mandatory_text(&eff_enc)?;
        }
        // Temporarily switch bit order if the prefix descriptor overrides `dfdl:bitOrder` and differs
        // from the active reader state. Skipping when equal or `None` avoids redundant alignment checks.
        let prev_bit_order = self.reader.bit_order();
        let switched_bit_order = if let Some(pfx_bit_order) = desc.bit_order {
            if pfx_bit_order != prev_bit_order {
                // `ensure_bit_order` enforces byte-boundary invariants when changing bit order.
                self.ensure_bit_order(pfx_bit_order)?;
                true
            } else {
                false
            }
        } else {
            // Descriptor matches current bit order: no switch or restore needed.
            false
        };
        // Record starting bit offset (after mandatory alignment and bit-order setup) so
        // `outer_consumed_bits` measures only the prefix representation bits, excluding preceding
        // alignment fill.
        let outer_start_bit = self.reader.position().0;
        let mut outer_consumed_chars: Option<usize> = None;
        // Dispatch to text or binary prefix parser based on `desc.representation`.
        let len = if is_text {
            self.read_text_prefix_length(desc, term, &eff_enc, bits, &mut outer_consumed_chars)
        } else {
            self.read_binary_prefix_length(desc, term, eff_bo, bits)
        }
        // On error, restore the previous bit order directly (without alignment checks) only if the
        // reader sits on a byte boundary, avoiding masking the primary parse/SDE error.
        .inspect_err(|_| {
            if switched_bit_order && self.alignment_bit_position().is_multiple_of(8) {
                self.reader.set_bit_order(prev_bit_order);
            }
        })?;
        // Restore the enclosing element's bit order before returning or parsing payload.
        if switched_bit_order {
            self.ensure_bit_order(prev_bit_order)?;
        }

        // Enforce XSD `maxInclusive` and `minInclusive` facets BEFORE `adjust_prefix_includes_length`,
        // because schema facets constrain the prefix simpleType's own encoded value rather than the
        // adjusted payload length. Compare in `i128` so `usize` values above `i64::MAX` compare safely.
        if let Some(max) = desc.max_inclusive {
            if (len as i128) > i128::from(max) {
                // Fall back to `"element"` when no explicit element name was supplied.
                let name = elem_name.unwrap_or("element");
                let msg = alloc::format!(
                    "Parse Error: failed check {name} ({len}) facet maxInclusive ({max})"
                );
                return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
            }
        }
        if let Some(min) = desc.min_inclusive {
            if (len as i128) < i128::from(min) {
                // Same `i128` widening guarantees lossless comparison for all `usize` and `i64` values.
                let name = elem_name.unwrap_or("element");
                let msg = alloc::format!(
                    "Parse Error: failed check {name} ({len}) facet minInclusive ({min})"
                );
                return Err(DFDLError::new(DFDLErrorKind::Parse, &msg));
            }
        }

        // Aggregate bits and characters consumed across the nested chain and this outer level.
        // `saturating_sub` and `saturating_add` guard bit accounting against arithmetic overflow.
        let outer_consumed_bits = self.reader.position().0.saturating_sub(outer_start_bit);
        let total_consumed_bits = nested_consumed_bits.saturating_add(outer_consumed_bits);
        // Only propagate character counts when encoding matches the parent consumer's encoding;
        // heterogeneous encodings invalidate summing character counts across levels.
        let total_consumed_chars = if eff_enc == *parent_encoding {
            // Both nested and outer levels must yield `Some` for the combined char count to remain exact.
            nested_consumed_chars
                .zip(outer_consumed_chars)
                .map(|(a, b)| a.saturating_add(b))
        } else {
            None
        };
        // Subtract total prefix consumption from `len` when `dfdl:prefixIncludesPrefixLength="yes"`,
        // passing the parent consumer's `utf16_width`, `parent_units`, and `parent_encoding` so
        // the subtraction matches the units expected by the enclosing element or outer prefix.
        let effective_len = if include_prefix_len {
            adjust_prefix_includes_length(
                len,
                desc,
                term.framing.utf16_width,
                parent_units,
                parent_encoding,
                total_consumed_bits,
                total_consumed_chars,
            )?
        } else {
            len
        };
        Ok((effective_len, total_consumed_bits, total_consumed_chars))
    }

    /// Parses a text-represented `dfdl:prefixLengthType` field into a non-negative `usize`.
    ///
    /// Executes the full text prefix pipeline in order:
    /// 1. Mandatory text alignment verification (when `AlignmentKind::Manual`) and bit availability check.
    /// 2. Character/byte extraction across sub-byte charsets (`char_bits()`), variable-width UTF-8,
    ///    variable-width UTF-16 with surrogate folding, or fixed-width byte/bit slices.
    /// 3. Trailing `dfdl:fillByte` trimming when `dfdl:textPadKind="none"`, followed by charset
    ///    decoding and `dfdl:encodingErrorPolicy="error"` validation.
    /// 4. Character padding stripping according to `dfdl:textNumberJustification` (preserving `"0"`
    ///    for all-zero strings when `pad_char == '0'`).
    /// 5. Integer parsing in `dfdl:textStandardBase`, with strict/lax `dfdl:textNumberPattern`
    ///    normalization for base 10.
    ///
    /// # Arguments
    ///
    /// - `desc`: Prefix type descriptor specifying encoding, padding, pattern, and base.
    /// - `term`: Enclosing `SemanticTerm` supplying alignment, encoding error policy, and text
    ///   number check policy defaults.
    /// - `eff_enc`: Resolved character encoding for this prefix field.
    /// - `bits`: Exact bit width to read (for `LengthUnits::Characters` under UTF-8/variable UTF-16,
    ///   `bits / 8` or `bits / 16` encodes the target character count).
    /// - `outer_consumed_chars`: Output slot populated with the exact decoded character count when
    ///   reading variable-width UTF-8 or UTF-16 text so `dfdl:prefixIncludesPrefixLength="yes"`
    ///   can subtract characters rather than fixed bit multiples.
    ///
    /// # Returns
    ///
    /// The non-negative decoded integer prefix length.
    ///
    /// # Errors
    ///
    /// - `DFDLErrorKind::Parse` for alignment errors (under `AlignmentKind::Manual`), EOF,
    ///   malformed character sequences under `encodingErrorPolicy="error"`, or unparseable text.
    /// - `DFDLErrorKind::SchemaDefinition` when the decoded integer is negative.
    /// - `DFDLErrorKind::ImplementationLimit` when the decoded integer exceeds `usize::MAX`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154)
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160)
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
    fn read_text_prefix_length(
        &mut self,
        desc: &PrefixLengthDescriptor,
        term: &SemanticTerm,
        eff_enc: &dfdl_core::encoding::EncodingKind,
        bits: usize,
        outer_consumed_chars: &mut Option<usize>,
    ) -> DFDLResult<usize> {
        let pad_char = desc.pad_char;
        // Under Manual alignment, verify mandatory text alignment without advancing the cursor;
        // Automatic alignment was already performed by `read_prefix_length_desc`.
        if term.framing.alignment_kind == AlignmentKind::Manual {
            self.check_mandatory_alignment(eff_enc)?;
        }
        // Ensure at least `bits` remain in the bitstream before reading characters or bytes.
        // Note: for variable-width UTF-8/UTF-16 character counts, `bits` is a lower-bound byte/word
        // count (`target_chars * 8` or `target_chars * 16`), so this check is still sound.
        if self.reader.available_bits() < bits {
            return Err(self.reader.insufficient_bits_err(bits));
        }
        // Decode raw bitstream into a Rust `String` via either the sub-byte or byte-aligned path.
        let s = if let Some(cb) = eff_enc.char_bits() {
            // Sub-byte encoding (e.g., 5/6/7-bit): switch to the encoding's required bit order
            // when the current reader bit order differs from the charset requirement.
            let req_bo = dfdl_core::encoding::encoding_required_bit_order(eff_enc);
            let prev_sub_bo = self.reader.bit_order();
            let switched_bo = req_bo.is_some_and(|bo| bo != prev_sub_bo);
            if let Some(bo) = req_bo.filter(|&bo| bo != prev_sub_bo) {
                // `ensure_bit_order` enforces byte alignment when switching bit ordering.
                self.ensure_bit_order(bo)?;
            }
            // Split `bits` into whole `cb`-bit characters and any leftover trailing bits;
            // `checked_div`/`checked_rem` safely yield `0` if `cb` were ever zero.
            let num_chars = bits.checked_div(cb).unwrap_or(0);
            let rem_bits = bits.checked_rem(cb).unwrap_or(0);
            // Read each `cb`-bit code unit and honour `encodingErrorPolicy` on invalid codes.
            // Wrapped in a closure so bit-order restoration runs even if decoding returns `Err`.
            let sub_res: DFDLResult<String> = (|| {
                let mut out = String::new();
                for _ in 0..num_chars {
                    // Read one sub-byte character code unit of width `cb` bits.
                    let code = self.reader.read_bits(cb)?;
                    if let Some(ch) = dfdl_core::encoding::decode_sub_byte_char_strict(code, eff_enc) {
                        out.push(ch);
                    } else if term.framing.encoding_error_policy_error {
                        // Fail immediately on unmapped code points under `encodingErrorPolicy="error"`.
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::Parse,
                            "Parse Error: Malformed character data in prefixed length under encodingErrorPolicy='error'",
                        ));
                    } else {
                        // Under `encodingErrorPolicy="replace"`, substitute the replacement character.
                        out.push(dfdl_core::encoding::decode_sub_byte_char(code, eff_enc));
                    }
                }
                // Consume any trailing sub-character slack bits so the total prefix span matches `bits`.
                if rem_bits > 0 {
                    self.reader.skip_bits(rem_bits)?;
                }
                Ok(out)
            })();
            // Restore the outer bit order when ending on a byte boundary; mid-byte callers stay
            // in the sub-byte bit order until the next byte boundary.
            if switched_bo && self.alignment_bit_position().is_multiple_of(8) {
                self.reader.set_bit_order(prev_sub_bo);
            }
            sub_res?
        } else {
            // Byte-oriented or multi-byte encoding: distinguish variable-width char counts from fixed bytes.
            // UTF-8 with `LengthUnits::Characters` reads variable 1..=4 byte sequences per code point.
            let is_utf8_chars = desc.length_units == LengthUnits::Characters
                && *eff_enc == dfdl_core::encoding::EncodingKind::Utf8;
            // UTF-16 with `LengthUnits::Characters` and `utf16Width="variable"` treats surrogate
            // pairs as a single DFDL character rather than two 16-bit code units.
            let is_utf16_var_chars = desc.length_units == LengthUnits::Characters
                && matches!(
                    eff_enc,
                    dfdl_core::encoding::EncodingKind::Utf16Be | dfdl_core::encoding::EncodingKind::Utf16Le
                )
                && term.framing.utf16_width == Utf16Width::Variable;
            let mut bytes = Vec::new();
            if is_utf8_chars {
                // `bits` carries `char_count * 8` (nominal 8 bits/char from `prefix_bits_for_encoding`
                // or `read_prefix_length_desc`); read exact UTF-8 code points across 1..=4-byte sequences.
                let target_chars = bits / 8;
                for _ in 0..target_chars {
                    // Append the raw UTF-8 bytes of one code point; `Some(target_chars)` provides context
                    // for truncation diagnostics.
                    self.read_utf8_char_bytes(&mut bytes, Some(target_chars))?;
                }
                // Record exact character count so `prefixIncludesPrefixLength` does not divide bits by 8.
                *outer_consumed_chars = Some(target_chars);
            } else if is_utf16_var_chars {
                // `bits` carries `char_count * 16`; read UTF-16 code units in stream byte order and
                // fold valid surrogate pairs into a single character per DFDL `utf16Width="variable"`.
                let target_chars = bits / 16;
                let is_be = *eff_enc == dfdl_core::encoding::EncodingKind::Utf16Be;
                for _ in 0..target_chars {
                    // Read the first 16-bit code unit (2 octets) and buffer raw bytes for later decode.
                    let b0 = self.read_binary_bits(8)? as u8;
                    let b1 = self.read_binary_bits(8)? as u8;
                    try_push(&mut bytes, b0)?;
                    try_push(&mut bytes, b1)?;
                    // Reconstruct the 16-bit code unit according to UTF-16BE vs UTF-16LE endianness.
                    let u = if is_be {
                        u16::from_be_bytes([b0, b1])
                    } else {
                        u16::from_le_bytes([b0, b1])
                    };
                    // On a high surrogate (`0xD800..=0xDBFF`), speculatively peek for a low surrogate.
                    if (0xD800..=0xDBFF).contains(&u) {
                        // Save a reader checkpoint in case the next 16 bits are missing or not a low surrogate.
                        let surr_cp = self.reader.checkpoint();
                        if let (Ok(sb0), Ok(sb1)) =
                            (self.read_binary_bits(8), self.read_binary_bits(8))
                        {
                            let sb0 = sb0 as u8;
                            let sb1 = sb1 as u8;
                            let u1 = if is_be {
                                u16::from_be_bytes([sb0, sb1])
                            } else {
                                u16::from_le_bytes([sb0, sb1])
                            };
                            // Consume the low surrogate (`0xDC00..=0xDFFF`) as part of the same character,
                            // or roll back so an unpaired high surrogate does not over-consume.
                            if (0xDC00..=0xDFFF).contains(&u1) {
                                try_push(&mut bytes, sb0)?;
                                try_push(&mut bytes, sb1)?;
                            } else {
                                // Next code unit is not a low surrogate: rewind to checkpoint.
                                let _ = self.reader.rollback(surr_cp);
                            }
                        } else {
                            // EOF before a second 16-bit unit: rewind so the unpaired high surrogate stays intact.
                            let _ = self.reader.rollback(surr_cp);
                        }
                    }
                }
                // Record exact character count (surrogate pairs counted as 1 char each).
                *outer_consumed_chars = Some(target_chars);
            } else {
                // Fixed byte/bit length (or `LengthUnits::Bytes` on UTF-8/UTF-16): read `bits / 8`
                // whole bytes and skip any trailing partial bits.
                let full_bytes = bits / 8;
                let rem_bits = bits % 8;
                for _ in 0..full_bytes {
                    let b = self.read_binary_bits(8)? as u8;
                    try_push(&mut bytes, b)?;
                }
                // Advance past any sub-byte trailing bits so `outer_consumed_bits` reflects `bits`.
                if rem_bits > 0 {
                    self.reader.skip_bits(rem_bits)?;
                }
                // For byte-measured variable-width encodings, infer consumed char count after decoding
                // so a character-measured parent can subtract exact characters if `rem_bits == 0`.
                let eff_var_enc = *eff_enc == dfdl_core::encoding::EncodingKind::Utf8
                    || (matches!(
                        eff_enc,
                        dfdl_core::encoding::EncodingKind::Utf16Be
                            | dfdl_core::encoding::EncodingKind::Utf16Le
                    ) && term.framing.utf16_width == Utf16Width::Variable);
                if eff_var_enc && rem_bits == 0 {
                    *outer_consumed_chars = dfdl_core::encoding::decode_text_bytes(&bytes, eff_enc)
                        .ok()
                        .map(|d| d.chars().count());
                }
            }
            // When `textPadKind="none"`, strip trailing `dfdl:fillByte` padding units before decoding
            // so unused trailing fill bytes inside fixed-width prefix fields do not corrupt parsing.
            // If `desc.fill_byte` is unset, inherit `term.framing.fill_byte` when explicitly defined.
            let decode_slice: &[u8] = if let Some(fb) = desc
                .fill_byte
                .or_else(|| {
                    term.framing
                        .fill_byte_defined
                        .then_some(term.framing.fill_byte)
                })
                .filter(|_| desc.text_pad_kind == Some(TextPadKind::None))
            {
                // Code-unit byte stride (e.g., 1 for ASCII/UTF-8, 2 for UTF-16, 4 for UTF-32).
                let unit_bytes = dfdl_core::encoding::encoding_unit_bits(eff_enc)
                    .div_ceil(8)
                    .max(1);
                let mut end = bytes.len();
                // Strip any partial trailing byte remainder first (when `bytes.len()` is not a
                // multiple of `unit_bytes`) if every trailing remainder byte equals `fb`.
                let tail_rem = end.checked_rem(unit_bytes).unwrap_or(0);
                if tail_rem > 0 {
                    let tail = bytes.get(end.saturating_sub(tail_rem)..end).unwrap_or(&[]);
                    if tail.iter().all(|&b| b == fb) {
                        end = end.saturating_sub(tail_rem);
                    }
                }
                // Strip whole code-unit-sized trailing chunks consisting solely of `fb`.
                while end >= unit_bytes {
                    let chunk = bytes.get(end.saturating_sub(unit_bytes)..end).unwrap_or(&[]);
                    if chunk.iter().all(|&b| b == fb) {
                        end = end.saturating_sub(unit_bytes);
                    } else {
                        break;
                    }
                }
                // Slice safely via `.get(..end)` without panicking even if `end == 0`.
                bytes.get(..end).unwrap_or(&[])
            } else {
                &bytes
            };
            // Decode bytes into UTF-8 text; fatal codec errors surface immediately as Parse Errors.
            let decoded = dfdl_core::encoding::decode_text_bytes(decode_slice, eff_enc).map_err(|e| {
                DFDLError::new(
                    DFDLErrorKind::Parse,
                    &alloc::format!("Parse Error: Invalid prefixed length encoding: {}", e),
                )
            })?;
            // Under `encodingErrorPolicy="error"`, also reject byte sequences that `decode_text_bytes`
            // decoded lossily using replacement characters.
            if term.framing.encoding_error_policy_error
                && dfdl_core::encoding::has_malformed_input(decode_slice, eff_enc)
            {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::Parse,
                    "Parse Error: Malformed character data in prefixed length under encodingErrorPolicy='error'",
                ));
            }
            decoded
        };
        // Remove character padding unless `textPadKind="none"`, respecting justification and `'0'`-only values.
        let trimmed = if desc.text_pad_kind == Some(TextPadKind::None) {
            s.as_str()
        } else {
            // Default to space pad and right justification per DFDL text number defaults.
            let pad_c = pad_char.unwrap_or(' ');
            let just = desc
                .text_number_justification
                .unwrap_or(TextJustification::Right);
            // Strip pad characters from the side opposite the justification alignment.
            let t = match just {
                TextJustification::Left => s.trim_end_matches(pad_c),
                TextJustification::Center => s.trim_matches(pad_c),
                TextJustification::Right | TextJustification::None => s.trim_start_matches(pad_c),
            };
            // Preserve `"0"` when zero-padded text consists solely of `'0'` pad characters (e.g., `"0000"`).
            if t.is_empty() && pad_c == '0' && !s.is_empty() && s.chars().all(|c| c == '0') {
                "0"
            } else {
                t
            }
        };
        // Resolve `textNumberCheckPolicy` (defaulting via `Default::default` if no text format
        // is attached to `term`) and `textStandardBase` (defaulting to base 10).
        let check_policy = term
            .text_format(self.schema)
            .map_or_else(Default::default, |tf| tf.text_number_check_policy);
        let radix = desc.text_standard_base.unwrap_or(10);
        let parsed_v: Option<i64> = if radix == 10 {
            if let Some(ref pat) = desc.text_number_pattern {
                // Attempt strict ICU/DFDL pattern parsing first:
                // - decimal separator `"."`, grouping separator `","`
                // - `None` virtual/exponent overrides, `TextTrimKind::None` (padding already stripped)
                // - `term.framing.ignore_case` for case-insensitive pattern literals/signs.
                let strict_v = crate::numbers::parse_strict_int_i64_with_exp(
                    trimmed,
                    Some(pat.as_str()),
                    ".",
                    ",",
                    None,
                    TextTrimKind::None,
                    None,
                    term.framing.ignore_case,
                );
                // Return immediately if strict parsing succeeded or if `textNumberCheckPolicy="strict"`.
                if strict_v.is_some() || check_policy == TextNumberCheckPolicy::Strict {
                    strict_v
                } else {
                    // Lax mode: normalize formatted text number and require zero fractional digits.
                    crate::numbers::normalize_text_number_with_opts(
                        trimmed,
                        Some(pat.as_str()),
                        ".",
                        ",",
                        None,
                        TextTrimKind::None,
                        false,
                        None,
                        term.framing.ignore_case,
                    )
                    .and_then(|(is_neg, norm)| {
                        // Normalized output may include a decimal point (e.g., `"12.00"`); accept
                        // only all-zero fractional digits since prefix lengths must be integral.
                        let int_str = if let Some((ni, nf)) = norm.split_once('.') {
                            if nf.bytes().any(|b| b != b'0') {
                                return None;
                            }
                            ni
                        } else {
                            norm.as_str()
                        };
                        // Parse unsigned magnitude first so `i64::MIN` (`2^63`) does not fail `parse::<i64>()`.
                        let abs_val = int_str.parse::<u64>().ok()?;
                        // Convert magnitude and sign into `i64`, handling `i64::MIN` (`|i64::MIN| = i64::MAX + 1`).
                        if is_neg {
                            let max_neg = (i64::MAX as u64).saturating_add(1);
                            if abs_val > max_neg {
                                None
                            } else if abs_val == max_neg {
                                Some(i64::MIN)
                            } else {
                                // Safe: `abs_val < 2^63`, so `abs_val as i64` is positive and `checked_neg` succeeds.
                                (abs_val as i64).checked_neg()
                            }
                        } else if abs_val > i64::MAX as u64 {
                            // Positive magnitude overflows `i64::MAX`.
                            None
                        } else {
                            Some(abs_val as i64)
                        }
                    })
                }
            } else {
                // No `textNumberPattern` specified: parse plain decimal integer directly.
                trimmed.parse::<i64>().ok()
            }
        } else {
            // Non-decimal radices (2, 8, 16) parse directly without ICU decimal patterns.
            i64::from_str_radix(trimmed, radix).ok()
        };
        // Map negative values to runtime Schema Definition Error and out-of-range values to ImplementationLimit.
        match parsed_v {
            // Decoded negative value -> runtime Schema Definition Error per DFDL §12.3.4.
            Some(v) if v < 0 => Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Runtime Schema Definition Error: Prefixed length result ({v}) must be non-negative"
                ),
            )),
            // Convert non-negative `i64` to `usize`, catching 32-bit target pointer-width overflow
            // where an `i64` length above `u32::MAX` cannot address memory.
            Some(v) => usize::try_from(v).map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::ImplementationLimit,
                    &alloc::format!("Prefixed length result ({v}) exceeds addressable usize range"),
                )
            }),
            // A leading `'-'` that failed `i64` parsing (e.g., `"-99999999999999999999"` overflowing
            // `i64::MIN`) still represents a negative length and must raise runtime SDE, not Parse Error.
            None if trimmed.starts_with('-') => Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Runtime Schema Definition Error: Prefixed length result ({trimmed}) must be non-negative"
                ),
            )),
            // Syntactically invalid, fractional, or empty text prefix value -> Parse Error.
            None => Err(DFDLError::new(
                DFDLErrorKind::Parse,
                &alloc::format!("Parse Error: Invalid text prefix length '{}'", trimmed),
            )),
        }
    }

    /// Parses a binary-represented `dfdl:prefixLengthType` field into a non-negative `usize`.
    ///
    /// Supports all four DFDL `binaryNumberRep` encodings:
    /// - `BinaryNumberRep::Packed`: IBM/mainframe packed decimal (`min_bits = 8`, trailing sign
    ///   nibble validated against `dfdl:binaryPackedSignCodes`).
    /// - `BinaryNumberRep::Bcd`: Unsigned binary-coded decimal (`min_bits = 4`, each nibble `0..=9`).
    /// - `BinaryNumberRep::Ibm4690Packed`: IBM 4690 packed decimal (`min_bits = 4`, odd high
    ///   nibbles filled with `0x0F`).
    /// - `BinaryNumberRep::Binary`: Two's-complement signed or unsigned binary integers of arbitrary
    ///   bit width up to 8192 bits (1024 bytes), honouring `eff_bo` (`BigEndian` vs `LittleEndian`)
    ///   and active `BitOrder`.
    ///
    /// # Arguments
    ///
    /// - `desc`: Prefix descriptor providing `binary_number_rep`, sign metadata, and packed sign codes.
    /// - `term`: Enclosing `SemanticTerm` providing fallback `binaryPackedSignCodes`.
    /// - `eff_bo`: Effective `ByteOrder` (`BigEndian` or `LittleEndian`) for binary integers.
    /// - `bits`: Exact bit width of the binary prefix field.
    ///
    /// # Returns
    ///
    /// The non-negative decoded integer prefix length.
    ///
    /// # Errors
    ///
    /// - `DFDLErrorKind::Parse` for insufficient bits, invalid nibble widths, or non-decimal BCD nibbles.
    /// - `DFDLErrorKind::SchemaDefinition` when a signed/packed/IBM4690 prefix decodes to a negative integer.
    /// - `DFDLErrorKind::ImplementationLimit` when `bits > 8192` or the value exceeds `usize::MAX`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
    fn read_binary_prefix_length(
        &mut self,
        desc: &PrefixLengthDescriptor,
        term: &SemanticTerm,
        eff_bo: ByteOrder,
        bits: usize,
    ) -> DFDLResult<usize> {
        match desc.binary_number_rep {
            BinaryNumberRep::Packed => {
                // Packed decimal requires at least 8 bits (1 digit nibble + 1 sign nibble);
                // odd nibble widths zero-pad the high nibble of byte 0.
                let bytes = self.read_exact_prefix_nibble_bytes(bits, 8, 0x00)?;
                // Prefer packed sign codes declared on the prefix type; fall back to the parent term's
                // `binaryPackedSignCodes` (defaulting to standard `"C D F F"` inside the decoder).
                let v = dfdl_core::util::decode_packed_decimal_with_signs(
                    &bytes,
                    desc.binary_packed_sign_codes.as_deref().or_else(|| {
                        term.binary_format(self.schema)
                            .and_then(|b| b.binary_packed_sign_codes.as_deref())
                    }),
                )?;
                // Negative packed decimal prefix length violates DFDL §12.3.4 -> runtime SDE.
                if v < 0 {
                    let msg = alloc::format!(
                        "Runtime Schema Definition Error: Prefixed length result ({v}) must be non-negative"
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                // Guard against `i128` -> `usize` truncation on 32-bit/64-bit targets.
                usize::try_from(v).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::ImplementationLimit,
                        &alloc::format!(
                            "Prefixed length result ({v}) exceeds addressable usize range"
                        ),
                    )
                })
            }
            dfdl_core::schema::types::BinaryNumberRep::Bcd => {
                // BCD is always unsigned, minimum 4 bits, zero-padded in the high nibble if odd.
                let bytes = self.read_exact_prefix_nibble_bytes(bits, 4, 0x00)?;
                // Accumulate decimal digits into `usize` (saturating on extreme widths).
                let mut acc: usize = 0;
                for b in bytes {
                    // Extract high (most-significant tens digit) and low (ones digit) nibbles
                    // from each big-endian BCD octet.
                    let hi = (b >> 4) & 0x0F;
                    let lo = b & 0x0F;
                    // Reject non-decimal nibbles (`0xA..=0xF`) as a Parse Error per DFDL §13.7.
                    if hi > 9 || lo > 9 {
                        return Err(DFDLError::new(
                            DFDLErrorKind::Parse,
                            &alloc::format!(
                                "Parse Error: Invalid BCD nibble in prefix length byte 0x{:02X}",
                                b
                            ),
                        ));
                    }
                    // Accumulate two decimal digits per byte using saturating base-10 Horner steps.
                    acc = acc
                        .saturating_mul(10)
                        .saturating_add(usize::from(hi))
                        .saturating_mul(10)
                        .saturating_add(usize::from(lo));
                }
                Ok(acc)
            }
            dfdl_core::schema::types::BinaryNumberRep::Ibm4690Packed => {
                // IBM 4690 packed decimal pads odd high nibbles with `0x0F` (unsigned filler).
                let bytes = self.read_exact_prefix_nibble_bytes(bits, 4, 0x0F)?;
                // `decode_ibm4690_packed` returns `i128` using IBM 4690 sign-nibble conventions.
                let v = dfdl_core::util::decode_ibm4690_packed(&bytes)?;
                // Negative IBM 4690 packed value -> runtime SDE.
                if v < 0 {
                    let msg = alloc::format!(
                        "Runtime Schema Definition Error: Prefixed length result ({v}) must be non-negative"
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                // Guard against `i128` -> `usize` overflow on large packed decimals.
                usize::try_from(v).map_err(|_| {
                    DFDLError::new(
                        DFDLErrorKind::ImplementationLimit,
                        &alloc::format!(
                            "Prefixed length result ({v}) exceeds addressable usize range"
                        ),
                    )
                })
            }
            dfdl_core::schema::types::BinaryNumberRep::Binary => {
                // Verify enough bits exist before consuming from the reader.
                if self.reader.available_bits() < bits {
                    return Err(self.reader.insufficient_bits_err(bits));
                }
                // Strip any XML namespace prefix (e.g., `"xs:int"` -> `"int"`) and treat standard
                // signed XSD integer/decimal local names as signed even if `is_signed` was left
                // `false` on synthetic/builtin descriptors.
                let clean_type = desc.name.split(':').next_back().unwrap_or(&desc.name);
                let is_signed_prefix = desc.is_signed
                    || matches!(
                        clean_type,
                        "byte" | "short" | "int" | "long" | "integer" | "decimal"
                    );
                if bits <= 64 {
                    // Fast path for `<= 64`-bit binary prefixes.
                    let prefix_val = self.read_binary_bits(bits)?;
                    // Reorder bytes for `LittleEndian` when the reader is in `MostSignificantBitFirst`
                    // bit order; under `LeastSignificantBitFirst`, `read_binary_bits` already yields
                    // the integer in little-endian bit/byte significance order.
                    let ordered_u128 = if eff_bo == ByteOrder::LittleEndian
                        && self.reader.bit_order()
                            != dfdl_core::io::traits::BitOrder::LeastSignificantBitFirst
                    {
                        u128::from(dfdl_core::util::order_integer_bytes(
                            prefix_val,
                            bits,
                            ByteOrder::LittleEndian,
                        ))
                    } else {
                        prefix_val as u128
                    };
                    // Check two's-complement MSB sign bit (`bits - 1`) and sign-extend via left-then-
                    // arithmetic-right `i128` shift so negative values report their exact decoded
                    // integer in the runtime SDE message.
                    if is_signed_prefix && bits > 0 {
                        let sign_bit = 1u128 << bits.saturating_sub(1);
                        if (ordered_u128 & sign_bit) != 0 {
                            let shift = 128usize.saturating_sub(bits);
                            let signed_v = ((ordered_u128 << shift) as i128) >> shift;
                            let msg = alloc::format!(
                                "Runtime Schema Definition Error: Prefixed length result ({signed_v}) must be non-negative"
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                    // Guard against `u128` -> `usize` overflow (e.g., 64-bit value on 32-bit platforms).
                    usize::try_from(ordered_u128).map_err(|_| {
                        DFDLError::new_static(
                            DFDLErrorKind::ImplementationLimit,
                            "Implementation Limit: Prefixed length exceeds addressable usize range",
                        )
                    })
                } else {
                    // Arbitrary-width (`bits > 64`) binary integer path, capped at 1024 bytes (8192 bits)
                    // to bound heap allocation (`Vec::with_capacity(total_bytes)`).
                    let total_bytes = bits.div_ceil(8);
                    if total_bytes > 1024 {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::ImplementationLimit,
                            "Implementation Limit: Binary prefix length bit width exceeds 8192-bit limit",
                        ));
                    }
                    // Decompose arbitrary bit width into any partial MSB byte (`leading_bits` in `1..=7`)
                    // and remaining whole octets (`full_bytes`). When `bits % 8 == 0`, `leading_bits == 8`
                    // (used below for `sign_mask = 1 << 7`) and `remaining_bits == bits`, so every byte
                    // is read in the `full_bytes` loop.
                    let rem8 = bits % 8;
                    let leading_bits = if rem8 == 0 { 8 } else { rem8 };
                    let remaining_bits = if leading_bits < 8 {
                        bits.saturating_sub(leading_bits)
                    } else {
                        bits
                    };
                    let full_bytes = remaining_bits / 8;
                    let mut raw_bytes = Vec::with_capacity(total_bytes);
                    // Normalize both byte orders into big-endian `raw_bytes` (`raw_bytes[0]` holds MSB).
                    if eff_bo == ByteOrder::LittleEndian {
                        // LittleEndian emits low-order whole bytes first, then the partial high byte,
                        // and reverses into big-endian order.
                        for _ in 0..full_bytes {
                            let b = self.read_binary_bits(8)? as u8;
                            try_push(&mut raw_bytes, b)?;
                        }
                        if leading_bits < 8 {
                            let b = self.read_binary_bits(leading_bits)? as u8;
                            try_push(&mut raw_bytes, b)?;
                        }
                        raw_bytes.reverse();
                    } else {
                        // BigEndian emits the partial high bits first, followed by remaining whole bytes.
                        if leading_bits < 8 {
                            let b = self.read_binary_bits(leading_bits)? as u8;
                            try_push(&mut raw_bytes, b)?;
                        }
                        for _ in 0..full_bytes {
                            let b = self.read_binary_bits(8)? as u8;
                            try_push(&mut raw_bytes, b)?;
                        }
                    }
                    // For signed prefixes, verify the MSB sign bit (`leading_bits - 1` of `raw_bytes[0]`)
                    // is zero; any two's-complement negative value is a runtime SDE.
                    if is_signed_prefix {
                        let first_byte = raw_bytes.first().copied().unwrap_or(0);
                        let sign_mask = 1u8 << leading_bits.saturating_sub(1);
                        if (first_byte & sign_mask) != 0 {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Runtime Schema Definition Error: Prefixed length result (negative) must be non-negative",
                            ));
                        }
                    }
                    // Fold big-endian bytes into `usize` via base-256 Horner accumulation, failing
                    // with ImplementationLimit if the magnitude overflows `usize::MAX`.
                    let mut acc = 0usize;
                    for b in raw_bytes {
                        acc = acc
                            .checked_mul(256)
                            .and_then(|v| v.checked_add(usize::from(b)))
                            .ok_or_else(|| {
                                DFDLError::new_static(
                                    DFDLErrorKind::ImplementationLimit,
                                    "Implementation Limit: Prefixed length exceeds addressable usize range",
                                )
                            })?;
                    }
                    Ok(acc)
                }
            }
        }
    }
}

/// Subtracts the consumed prefix length from `len` when `dfdl:prefixIncludesPrefixLength="yes"`.
///
/// Converts `total_consumed_bits` (or `total_consumed_chars` for variable-width character encodings)
/// into `parent_units` and verifies that `len >= prefix_units` so the adjusted payload length is
/// non-negative:
/// - `LengthUnits::Bits`: subtracts `total_consumed_bits` directly.
/// - `LengthUnits::Bytes`: requires `total_consumed_bits` to be a multiple of 8 and subtracts octets.
/// - `LengthUnits::Characters`: for variable-width UTF-8 or `utf16Width="variable"` UTF-16, uses
///   `total_consumed_chars` when available; otherwise requires `total_consumed_bits` to be a
///   non-zero multiple of `encoding_char_width_bits(parent_encoding)`.
///
/// # Arguments
///
/// - `len`: Raw decoded prefix value in `parent_units` prior to adjustment.
/// - `desc`: Prefix descriptor (used for error reporting with `desc.name`).
/// - `utf16_width`: Parent element's `dfdl:utf16Width` policy (`Fixed` vs `Variable`).
/// - `parent_units`: Parent consumer's `dfdl:lengthUnits` (`Bits`, `Bytes`, or `Characters`).
/// - `parent_encoding`: Parent consumer's effective character encoding.
/// - `total_consumed_bits`: Total bits consumed by the prefix (including nested prefixes).
/// - `total_consumed_chars`: Exact decoded character count if all levels shared `parent_encoding`.
///
/// # Returns
///
/// `len - prefix_units` representing the remaining payload length in `parent_units`.
///
/// # Errors
///
/// - `DFDLErrorKind::SchemaDefinition` if `total_consumed_bits` is not divisible by 8 (for
///   `Bytes`) or by the character width (for fixed-width `Characters`), or if `len < prefix_units`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154)
fn adjust_prefix_includes_length(
    len: usize,
    desc: &PrefixLengthDescriptor,
    utf16_width: Utf16Width,
    parent_units: LengthUnits,
    parent_encoding: &dfdl_core::encoding::EncodingKind,
    total_consumed_bits: usize,
    total_consumed_chars: Option<usize>,
) -> DFDLResult<usize> {
    // Convert total prefix consumption into `parent_units` so it can be subtracted from `len`.
    let prefix_units = match parent_units {
        // Bit-measured parents subtract the exact consumed bit count directly.
        LengthUnits::Bits => total_consumed_bits,
        LengthUnits::Bytes => {
            // Byte-measured parents require the total consumed prefix width to be octet-aligned;
            // report `desc.name` in the SDE so schema authors can locate the misaligned prefix type.
            if !total_consumed_bits.is_multiple_of(8) {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: dfdl:prefixIncludesPrefixLength=\"yes\" requires prefix length ({} bits) to be a multiple of 8 bits for dfdl:lengthUnits=\"bytes\" (prefixLengthType '{}')",
                        total_consumed_bits, desc.name
                    ),
                ));
            }
            // Exact integer division because divisibility by 8 was just verified.
            total_consumed_bits / 8
        }
        LengthUnits::Characters => {
            // Variable-width UTF-8 and variable UTF-16 prefer exact counted characters when available.
            let parent_is_var_chars = *parent_encoding == dfdl_core::encoding::EncodingKind::Utf8
                || (matches!(
                    parent_encoding,
                    dfdl_core::encoding::EncodingKind::Utf16Be | dfdl_core::encoding::EncodingKind::Utf16Le
                ) && utf16_width == Utf16Width::Variable);
            if parent_is_var_chars {
                if let Some(ch_count) = total_consumed_chars {
                    // Exact decoded character count is available (e.g., UTF-8/UTF-16 text prefix
                    // sharing the parent's encoding): subtract characters directly.
                    ch_count
                } else {
                    // Fallback when prefix encoding differed from parent encoding (or binary prefix):
                    // require `total_consumed_bits` to be a multiple of the nominal character width `cb`.
                    let cb = dfdl_core::encoding::encoding_char_width_bits(parent_encoding);
                    if cb == 0 || !total_consumed_bits.is_multiple_of(cb) {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: dfdl:prefixIncludesPrefixLength=\"yes\" requires prefix length ({} bits) to be a multiple of character width ({} bits) for dfdl:lengthUnits=\"characters\" (prefixLengthType '{}')",
                                total_consumed_bits, cb, desc.name
                            ),
                        ));
                    }
                    total_consumed_bits.checked_div(cb).unwrap_or(0)
                }
            } else {
                // Fixed-width encodings require `total_consumed_bits` to be an exact multiple of `cb`
                // (also guarding against `cb == 0` for non-character-width encodings).
                let cb = dfdl_core::encoding::encoding_char_width_bits(parent_encoding);
                if cb == 0 || !total_consumed_bits.is_multiple_of(cb) {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: dfdl:prefixIncludesPrefixLength=\"yes\" requires prefix length ({} bits) to be a multiple of character width ({} bits) for dfdl:lengthUnits=\"characters\" (prefixLengthType '{}')",
                            total_consumed_bits, cb, desc.name
                        ),
                    ));
                }
                total_consumed_bits.checked_div(cb).unwrap_or(0)
            }
        }
    };
    // Subtracting a prefix larger than the encoded total length yields a negative payload -> SDE.
    if len < prefix_units {
        // Compute signed difference via `i64` for diagnostic clarity without wraparound.
        let diff = (len as i64).saturating_sub(prefix_units as i64);
        let msg = alloc::format!(
            "Runtime Schema Definition Error: Prefixed length result ({len}) after dfdl:prefixIncludesPrefixLength adjustment is negative ({diff}), must be non-negative"
        );
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    }
    // Safe: `len >= prefix_units` was just verified above, so `saturating_sub` equals exact `len - prefix_units`.
    Ok(len.saturating_sub(prefix_units))
}
