//! Binary decoding and parsing logic for the DFDL parser engine.
//!
//! # Architecture Role
//!
//! This module implements all binary-representation scalar parsing methods on
//! `ParserEngine`, driven by a precomputed `PhysicalCodecPlan` and the resolved
//! `SemanticTerm` metadata. It reads raw bit and byte sequences from `self.reader`
//! (`BitReader`) and produces typed `DfdlValue` infoset values across all DFDL
//! binary representations:
//! - Standard twos-complement signed/unsigned integers (`1..=64` bits) and
//!   arbitrary-width `xs:decimal` / `xs:integer` / `xs:nonNegativeInteger` values.
//! - Packed decimal (`binaryNumberRep="packed"`), IBM 4690 packed
//!   (`binaryNumberRep="ibm4690Packed"`), and unsigned BCD (`binaryNumberRep="bcd"`).
//! - IEEE-754 and IBM 390 hexadecimal floating-point (`xs:float`, `xs:double`).
//! - Binary `xs:boolean` with optional custom `binaryBooleanTrueRep` /
//!   `binaryBooleanFalseRep` integer representations.
//! - Opaque `xs:hexBinary` and fixed/sub-byte binary `xs:string` payloads.
//! - Binary calendar values (`binarySeconds`, `binaryMilliseconds`, `packed`,
//!   `bcd`, and `ibm4690Packed`).
//!
//! # Key Invariants
//!
//! - **Bit vs. byte ordering**: `eff_byte_order` records the schema byte order
//!   (`BigEndian` or `LittleEndian`), while `int_byte_order` adjusts for
//!   `BitOrder::LeastSignificantBitFirst` where `BitReader::read_bits` already
//!   assembles multi-byte words in little-endian significance.
//! - **Static vs. runtime error kinds**: Invalid static lengths (`explicit` or
//!   `implicit`) raise `DFDLErrorKind::SchemaDefinition`, whereas invalid
//!   runtime lengths (`prefixed`, `endOfParent`, or expression-valued
//!   `has_dynamic_length`) raise `DFDLErrorKind::Parse`.
//! - **Overflow-free arbitrary-precision decimals**: Packed, BCD, and >64-bit
//!   binary decimals convert multi-byte magnitudes via base-`10^9` limb
//!   division and apply `dfdl:binaryDecimalVirtualPoint` purely via string
//!   decimal-point placement.
//! - **Stack fast paths**: Calendar digit decoders avoid heap allocation for
//!   common payloads up to 64 bytes (`small_bytes` / `stack_digits`).
//!
//! # Dataflow Overview
//!
//! ```text
//! parse_binary_value_with_plan(plan, simple_type, term, dynamic_len)
//!   ├── resolve effective LengthUnits (`endOfParent` -> Bits) & requested_bits_opt
//!   ├── validate_binary_length_constraints(...)
//!   ├── compute eff_byte_order & int_byte_order (BitOrder::LeastSignificantBitFirst aware)
//!   ├── unwrap PhysicalCodecPlan::RepType -> wire_plan
//!   └── dispatch:
//!         ├── BinaryPacked          -> parse_binary_packed_number  -> read_nibble_bytes + decimal_digits_to_dfdl_value
//!         ├── BinaryBcd             -> parse_binary_bcd_number     -> read_nibble_bytes + decimal_digits_to_dfdl_value
//!         ├── BinaryStandardInt     -> parse_binary_standard_int   -> decode_binary_standard_int_bits
//!         ├── BinaryBoolean         -> parse_binary_boolean        -> decode_binary_boolean_bits
//!         ├── BinaryFloat           -> parse_binary_float_or_double-> IEEE / IBM 390 hex float
//!         ├── BinaryHex             -> parse_binary_hex_binary     -> octets + maxHexBinaryLengthInBytes
//!         ├── BinaryString / Text*  -> parse_binary_string         -> sub-byte / UTF-8 / byte decode
//!         ├── BinaryDecimalOrBigInt -> parse_binary_decimal_or_integer -> <=64-bit u64 or >64-bit 2's-comp
//!         └── BinaryCalendar        -> parse_binary_calendar       -> epoch seconds/millis or packed/BCD digits
//! ```
//!
//! # Framing and Error Semantics
//!
//! ```text
//! lengthKind       | dynamic_len        | Error kind on bad bit width
//! -----------------+--------------------+-----------------------------
//! Explicit         | Some(static_len)   | SchemaDefinition
//! Implicit         | None               | SchemaDefinition
//! Prefixed         | Some(prefix_len)   | Parse
//! EndOfParent      | None (or Bits)     | Parse
//! (expression)     | Some(eval_len)     | Parse (has_dynamic_length)
//! Delimited        | None               | SchemaDefinition (if illegal)
//! ```
//!
//! - `lengthKind="endOfParent"` forces effective `lengthUnits` to `Bits` for binary
//!   scalars, overriding `lengthUnits="characters"` or `"bytes"` where specified.
//! - Sub-byte bit reads under `BitOrder::MostSignificantBitFirst` left-align partial
//!   trailing chunks (`< 8` bits) in `xs:hexBinary` and `xs:string` byte buffers.
//!
//! # Key Module Helpers and Collaboration
//!
//! - `dfdl_kernel::shared::binary_scalar`: shared bit-order-adjusted endianness helpers
//!   (`effective_int_byte_order_parse`, `sign_extend`, `decode_binary_standard_int_bits`,
//!   `validate_binary_boolean_rep`, `decode_binary_boolean_bits`, and float bit reordering).
//! - `dfdl_core::util`: packed/IBM-4690 decoders (`decode_packed_decimal_checked`,
//!   `decode_ibm4690_packed_str`, `validate_packed_sign_nibble`), `order_integer_bytes`,
//!   IBM 390 float decoders (`decode_ibm390_f32`, `decode_ibm390_f64`), and virtual-point /
//!   signedness resolvers (`effective_binary_signed`, `effective_virtual_point`,
//!   `is_binary_number_type`).
//! - `dfdl_core::encoding`: sub-byte character decoding (`decode_sub_byte_char`) and full byte
//!   decoding (`decode_text_bytes`).
//! - `crate::calendar::binary`: epoch calendar decoding
//!   (`parse_binary_seconds_or_millis_plan`) and pattern-based calendar parsing
//!   (`parse_calendar_from_digits_sir`).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Byte Order)
//! - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (Bit Order)
//! - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (Length Units)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Number Properties)
//! - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (`dfdl:binaryNumberRep`)
//! - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary Float Properties)
//! - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary Boolean Properties)
//! - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) (Binary Calendar Properties)
//! - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (Opaque / `xs:hexBinary` Properties)

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::{DfdlSimpleType, DfdlValue};
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::util::try_push;
use dfdl_sir::semantic::{BinaryFormatPlan, SemanticTerm};
use dfdl_sir::types::{
    BinaryCalendarRep, BinaryFloatRep, BinaryNumberRep, LengthKind, LengthUnits,
};

mod float_bool_hex;
mod packed;

use super::ParserEngine;

/// Re-exported two's-complement sign-extension helper shared with sibling parser
/// submodules (such as length-prefix and choice dispatchers).
pub(crate) use dfdl_kernel::shared::binary_scalar::sign_extend;

// Binary-representation parsing methods on `ParserEngine`.
impl<'a> ParserEngine<'a> {
    /// Reads up to 64 raw bits from the underlying `BitReader` in the active bit order.
    ///
    /// A zero-bit read short-circuits to `Ok(0)` without touching the reader, allowing
    /// degenerate zero-length guards or optional bit reads to execute safely.
    ///
    /// # Arguments
    ///
    /// * `bits` - Number of bits to consume; clamped to at most `64` via `bits.min(64)`.
    ///
    /// # Returns
    ///
    /// Unsigned 64-bit word holding the `bits` read, right-aligned in the low bits.
    ///
    /// # Errors
    ///
    /// Propagates `DFDLErrorKind::Parse` (insufficient bits / EOF) from `BitReader::read_bits`
    /// if fewer than `bits` remain in the input stream.
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    pub(crate) fn read_binary_bits(&mut self, bits: usize) -> DFDLResult<u64> {
        // Short-circuit 0-bit reads to avoid unnecessary BitReader calls.
        if bits == 0 {
            return Ok(0);
        }
        // Clamp to 64 bits because `BitReader::read_bits` returns a single `u64` word.
        self.reader.read_bits(bits.min(64))
    }

    /// Converts an arbitrary-length unsigned big-endian byte slice into a base-10 decimal string.
    ///
    /// Strips leading zero octets, packs the remaining big-endian magnitude into base-`2^32`
    /// limbs (least-significant limb first), and repeatedly divides the multi-limb integer by
    /// `10^9` (`1_000_000_000`) to extract 9-digit base-10 chunks without `u64`/`u128` overflow.
    ///
    /// # Arguments
    ///
    /// * `bytes` - Big-endian unsigned integer octets (may be empty or have leading zeros).
    ///
    /// # Returns
    ///
    /// Normalized ASCII decimal string with no leading zeros (`"0"` for empty or all-zero slices).
    ///
    /// # Algorithm
    ///
    /// ```text
    /// big-endian bytes: [ b_0, b_1, ..., b_{n-1} ] (after stripping leading 0x00)
    ///        │
    ///        ▼ chunk right-to-left into 32-bit limbs (LSW at index 0)
    /// limbs: [ limb_0, limb_1, ..., limb_{k-1} ]  (base 2^32)
    ///        │
    ///        ▼ repeatedly divide by 10^9 (top-down carry: (rem << 32) | limb)
    /// dec_chunks: [ chunk_0, chunk_1, ... ]       (base 10^9, LSD chunk first)
    ///        │
    ///        ▼ emit highest chunk unpadded, lower chunks zero-padded `{:09}`
    /// ASCII decimal string (e.g. "340282366920938463463374607431768211455")
    /// ```
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
    /// * [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    pub(crate) fn bytes_to_decimal_string(bytes: &[u8]) -> DFDLResult<String> {
        // Skip leading zero bytes to minimize the number of 32-bit limbs processed.
        let start = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len());
        let sig_bytes = bytes.get(start..).unwrap_or(&[]);
        // Fast-exit with `"0"` when the slice is empty or contains only zero bytes.
        if sig_bytes.is_empty() {
            return Ok(String::from("0"));
        }

        // Pack big-endian bytes into base-2^32 limbs stored in little-endian limb order.
        let mut limbs: Vec<u32> = Vec::new();
        let mut rem_bytes = sig_bytes;
        while !rem_bytes.is_empty() {
            // Take up to 4 trailing bytes (least-significant first) for the next 32-bit limb.
            let chunk_len = rem_bytes.len().min(4);
            let split_idx = rem_bytes.len().saturating_sub(chunk_len);
            let mut limb = 0u32;
            // Shift each byte of the big-endian chunk into the 32-bit limb accumulator.
            if let Some(chunk) = rem_bytes.get(split_idx..) {
                for &b in chunk {
                    limb = (limb << 8) | (b as u32);
                }
            }
            dfdl_core::util::try_push(&mut limbs, limb)?;
            // Advance slice window toward the most-significant bytes.
            rem_bytes = rem_bytes.get(..split_idx).unwrap_or(&[]);
        }

        // Repeatedly divide the multi-limb integer by 10^9 to yield decimal chunks (LSD first).
        let mut dec_chunks: Vec<u32> = Vec::new();
        while !limbs.is_empty() {
            let mut rem = 0u64;
            // Long division from most-significant limb down to least-significant limb.
            for limb in limbs.iter_mut().rev() {
                // Combine prior 10^9 remainder with the current 32-bit limb into a 64-bit dividend.
                let cur = (rem << 32) | (*limb as u64);
                *limb = (cur / 1_000_000_000) as u32;
                rem = cur % 1_000_000_000;
            }
            // Store the 9-digit base-10 remainder (0..=999_999_999).
            dfdl_core::util::try_push(&mut dec_chunks, rem as u32)?;
            // Trim newly zeroed high-order limbs so the outer loop terminates cleanly.
            while limbs.last() == Some(&0) {
                limbs.pop();
            }
        }

        // Format the most-significant chunk without zero-padding, then zero-pad all lower chunks to 9 digits.
        let mut s = String::new();
        if let Some(&highest) = dec_chunks.last() {
            let part = alloc::format!("{}", highest);
            s.try_reserve(part.len()).map_err(|_| {
                DFDLError::limit_static(
                    dfdl_core::LimitKind::OutOfMemory,
                    "Implementation Limit: out of memory formatting decimal magnitude",
                )
            })?;
            s.push_str(&part);
        }
        // Emit remaining base-10^9 chunks from most-significant to least-significant with 9-digit padding.
        for &chunk in dec_chunks.iter().rev().skip(1) {
            let part = alloc::format!("{:09}", chunk);
            s.try_reserve(part.len()).map_err(|_| {
                DFDLError::limit_static(
                    dfdl_core::LimitKind::OutOfMemory,
                    "Implementation Limit: out of memory formatting decimal magnitude",
                )
            })?;
            s.push_str(&part);
        }
        // Guard against unexpected empty output.
        if s.is_empty() {
            Ok(String::from("0"))
        } else {
            Ok(s)
        }
    }

    /// Formats a signed 64-bit integer with a `dfdl:binaryDecimalVirtualPoint` scale exponent.
    ///
    /// Test-only convenience wrapper delegating to `format_virtual_decimal_str`.
    ///
    /// # Arguments
    ///
    /// * `val` - Unscaled signed 64-bit integer value.
    /// * `scale` - Virtual decimal point exponent (`dfdl:binaryDecimalVirtualPoint`).
    ///
    /// # Returns
    ///
    /// Decimal string scaled by `10^(-scale)`.
    ///
    /// # Examples
    ///
    /// ```text
    /// format_virtual_decimal(1234,  2) == "12.34"
    /// format_virtual_decimal(1234, -2) == "123400"
    /// format_virtual_decimal(0,     3) == "0.000"
    /// ```
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
    #[cfg(test)]
    pub(crate) fn format_virtual_decimal(val: i64, scale: i32) -> String {
        // Delegate to the arbitrary-precision string formatter.
        Self::format_virtual_decimal_str(&alloc::format!("{}", val), scale).unwrap_or_default()
    }

    /// Applies a `dfdl:binaryDecimalVirtualPoint` scale exponent to an arbitrary-precision
    /// integer digit string.
    ///
    /// Computes `val * 10^(-scale)` purely by string manipulation:
    /// - `scale > 0`: shifts the decimal point `scale` places left (inserting `"0."` and leading
    ///   fractional zeros when `digits.len() <= scale`).
    /// - `scale < 0`: appends `|scale|` trailing zeros (shifting the decimal point right).
    /// - `scale == 0`: preserves the normalized integer string without a fractional part.
    /// - Zero magnitudes always normalize to `"0"` for `scale <= 0` or `"0."` followed by `scale`
    ///   zeros for `scale > 0` (never `"-0"`).
    ///
    /// # Arguments
    ///
    /// * `val_str` - Optional leading `'-'` followed by ASCII decimal digits.
    /// * `scale` - Signed `dfdl:binaryDecimalVirtualPoint` value.
    ///
    /// # Returns
    ///
    /// Normalized decimal string suitable for `DfdlValue::Decimal` or further integer checking.
    ///
    /// # Examples
    ///
    /// ```text
    /// ("12345",  2) -> "123.45"
    /// ("-42",    4) -> "-0.0042"
    /// ("42",    -3) -> "42000"
    /// ("-000",   2) -> "0.00"
    /// ("-000",   0) -> "0"
    /// ```
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::ImplementationLimit` if `|scale|` exceeds `MAX_VIRTUAL_DECIMAL_SCALE`
    /// or if fallible string allocation fails (`AUD-M07`).
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
    pub(crate) fn format_virtual_decimal_str(val_str: &str, scale: i32) -> DFDLResult<String> {
        // Bound wire/schema-driven zero padding so extreme `binaryDecimalVirtualPoint` values
        // cannot trigger multi-gigabyte allocations or OOM aborts (`AUD-M07`).
        const MAX_VIRTUAL_DECIMAL_SCALE: usize = 1_048_576;
        let abs_scale = scale.unsigned_abs() as usize;
        if abs_scale > MAX_VIRTUAL_DECIMAL_SCALE {
            return Err(DFDLError::limit_static(dfdl_core::LimitKind::OutOfMemory,
                "Implementation Limit: binaryDecimalVirtualPoint magnitude exceeds maximum supported scale",
            ));
        }
        // Helper to reserve exact string capacity fallibly without aborting on OOM.
        let try_alloc_string = |cap: usize| -> DFDLResult<String> {
            let mut out = String::new();
            out.try_reserve_exact(cap).map_err(|_| {
                DFDLError::limit_static(
                    dfdl_core::LimitKind::OutOfMemory,
                    "Implementation Limit: Memory allocation failed formatting virtual decimal",
                )
            })?;
            Ok(out)
        };
        // Separate sign prefix and strip leading zeros from the digit magnitude.
        let is_neg = val_str.starts_with('-');
        let raw_digits = val_str.strip_prefix('-').unwrap_or(val_str);
        // Normalize leading zeros so `"0"` is the canonical zero string.
        let stripped = raw_digits.trim_start_matches('0');
        let digits = if stripped.is_empty() { "0" } else { stripped };
        // Canonicalize zero values without a negative sign; preserve fractional zeros when `scale > 0`.
        if digits == "0" {
            // Non-positive virtual point leaves zero as plain `"0"`.
            if scale <= 0 {
                return Ok(String::from("0"));
            }
            // Positive virtual point requires `0.` followed by `scale` fractional zeros.
            let mut out = try_alloc_string(abs_scale.saturating_add(2))?;
            out.push_str("0.");
            out.extend(core::iter::repeat_n('0', abs_scale));
            return Ok(out);
        }
        // Identity scaling: return normalized signed integer digits.
        if scale == 0 {
            let mut out = try_alloc_string(digits.len().saturating_add(usize::from(is_neg)))?;
            if is_neg {
                out.push('-');
            }
            out.push_str(digits);
            return Ok(out);
        }
        // Negative virtual point multiplies the magnitude by 10^|scale| by appending trailing zeros.
        if scale < 0 {
            // Reserve capacity for optional `-`, existing digits, and `|scale|` trailing zeros.
            let cap = digits
                .len()
                .checked_add(abs_scale)
                .and_then(|n| n.checked_add(usize::from(is_neg)))
                .ok_or_else(|| {
                    DFDLError::limit_static(
                        dfdl_core::LimitKind::TunableLimit,
                        "Implementation Limit: Virtual decimal length overflow",
                    )
                })?;
            let mut out = try_alloc_string(cap)?;
            if is_neg {
                out.push('-');
            }
            out.push_str(digits);
            out.extend(core::iter::repeat_n('0', abs_scale));
            return Ok(out);
        }
        // Positive virtual point divides by 10^scale by inserting a decimal point.
        let sign_len = usize::from(is_neg);
        if digits.len() <= abs_scale {
            // Fewer digits than `scale`: emit optional `"-"`, `"0."`, and leading zeros.
            let cap = abs_scale
                .checked_add(2)
                .and_then(|n| n.checked_add(sign_len))
                .ok_or_else(|| {
                    DFDLError::limit_static(
                        dfdl_core::LimitKind::TunableLimit,
                        "Implementation Limit: Virtual decimal length overflow",
                    )
                })?;
            let mut out = try_alloc_string(cap)?;
            if is_neg {
                out.push('-');
            }
            out.push_str("0.");
            out.extend(core::iter::repeat_n(
                '0',
                abs_scale.saturating_sub(digits.len()),
            ));
            out.push_str(digits);
            Ok(out)
        } else {
            // Split digits into integer prefix and `scale`-digit fractional suffix.
            let split_pos = digits.len().saturating_sub(abs_scale);
            let head = digits.get(..split_pos).unwrap_or("");
            let tail = digits.get(split_pos..).unwrap_or("");
            let cap = digits
                .len()
                .checked_add(1)
                .and_then(|n| n.checked_add(sign_len))
                .ok_or_else(|| {
                    DFDLError::limit_static(
                        dfdl_core::LimitKind::TunableLimit,
                        "Implementation Limit: Virtual decimal length overflow",
                    )
                })?;
            let mut out = try_alloc_string(cap)?;
            if is_neg {
                out.push('-');
            }
            out.push_str(head);
            out.push('.');
            out.push_str(tail);
            Ok(out)
        }
    }

    /// Reads byte- or 4-bit-nibble-aligned packed/BCD data into a byte vector.
    ///
    /// When `dynamic_len` is `Some(l)` and effective length units are `Bits`:
    /// - Validates that `l > 0` and `l` is a multiple of `4` (each nibble holds one BCD/packed
    ///   digit or sign code).
    /// - When `l % 8 == 4` (odd nibble count), reads the leading 4-bit nibble first and packs
    ///   `(odd_nibble_pad << 4) | first_nibble` as the initial synthetic byte so downstream
    ///   byte-oriented decoders see exact digit nibbles (for example `0x0` for standard packed/BCD
    ///   or `0xF` for IBM 4690 leading pad).
    ///
    /// When `dynamic_len` is `None` (delimited or `endOfParent` framing), reads whole bytes
    /// until an in-scope delimiter (when `lengthKind != endOfParent`) or EOF.
    ///
    /// # Arguments
    ///
    /// * `dynamic_len` - Explicit/prefixed length in `eff_units`, or `None` for delimited/`endOfParent`.
    /// * `term` - Resolved `SemanticTerm` carrying `length_kind`, `length_units`, and terminator metadata.
    /// * `odd_nibble_pad` - High-nibble pad (`0x00` or `0x0F`) prepended when bit length is `8k + 4`.
    ///
    /// # Returns
    ///
    /// Byte vector containing the aligned packed/BCD payload.
    ///
    /// # Errors
    ///
    /// * `DFDLErrorKind::SchemaDefinition` if static bit length is `0` or not divisible by `4`.
    /// * `DFDLErrorKind::Parse` if runtime/prefixed bit length is `0` or not divisible by `4`,
    ///   or if `BitReader` lacks the requested bits.
    ///
    /// # Wire Alignment for `8k + 4` Bit Lengths
    ///
    /// ```text
    /// bitstream (12 bits = 3 nibbles): [ d0 | d1 | sign ]
    ///   1. read_binary_bits(4) -> d0
    ///   2. push ((odd_nibble_pad & 0x0F) << 4) | (d0 & 0x0F)   // synthetic byte 0
    ///   3. read_binary_bits(8) -> (d1 << 4) | sign             // byte 1
    /// ```
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147)
    /// * [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
    pub(super) fn read_nibble_bytes(
        &mut self,
        dynamic_len: Option<usize>,
        term: &SemanticTerm,
        odd_nibble_pad: u8,
    ) -> DFDLResult<Vec<u8>> {
        let mut bytes = Vec::new();
        // `endOfParent` always evaluates remaining payload in bits rather than bytes/chars.
        let eff_units = if term.framing.length_kind == LengthKind::EndOfParent {
            LengthUnits::Bits
        } else {
            term.framing.length_units
        };
        if let Some(l) = dynamic_len {
            let runtime_or_prefixed_len = term.framing.length_kind == LengthKind::Prefixed
                || term.framing.length_kind == LengthKind::EndOfParent
                || term.framing.has_dynamic_length
                || self
                    .core
                    .schema
                    .term_expr_ast(term.id, dfdl_sir::semantic::ExprOrigin::Length)
                    .is_some();
            let nibble_err_kind = if runtime_or_prefixed_len {
                DFDLErrorKind::Parse
            } else {
                DFDLErrorKind::SchemaDefinition
            };
            let rep = if odd_nibble_pad == 0x0F {
                dfdl_kernel::shared::nibble::NibbleRep::Ibm4690Packed
            } else {
                dfdl_kernel::shared::nibble::NibbleRep::Bcd
            };
            return rep.read_exact_nibble_bytes(
                self.reader,
                l,
                eff_units,
                nibble_err_kind,
                |rd, n| rd.read_bits(n),
            );
        } else {
            // Unbounded (delimited / endOfParent): scan byte-by-byte until delimiter or EOF.
            let scan_delimiters = term.framing.length_kind != LengthKind::EndOfParent;
            let static_term_lit = self.core.schema.static_delim_raw(term.framing.terminator);
            loop {
                if scan_delimiters {
                    let mut matched_in_scope = false;
                    // Check the element's own static terminator before checking enclosing delimiters.
                    if let Some(t) = static_term_lit {
                        if !t.is_empty() && self.peek_literal_delimiter(t) {
                            matched_in_scope = true;
                        }
                    }
                    // Fall back to any enclosing separator/terminator currently in scope.
                    if !matched_in_scope && self.peek_any_in_scope_delimiter() {
                        matched_in_scope = true;
                    }
                    // Stop before consuming delimiter bytes.
                    if matched_in_scope {
                        break;
                    }
                }
                // Stop cleanly on EOF when reading delimited/endOfParent octets.
                let Ok(b) = self.read_binary_bits(8) else {
                    break;
                };
                try_push(&mut bytes, b as u8)?;
            }
        }
        Ok(bytes)
    }

    /// Converts an arbitrary-precision `(is_neg, digits)` packed or BCD magnitude into `simple_type`.
    ///
    /// Handles both arbitrary-precision string-backed XSD types (`xs:decimal`, `xs:integer`,
    /// `xs:nonNegativeInteger`, and fallback `xs:string`) and fixed-width machine integer types
    /// (`xs:byte`..`xs:long` and `xs:unsignedByte`..`xs:unsignedLong`).
    ///
    /// For `xs:integer` and `xs:nonNegativeInteger`, rejects non-zero fractional parts introduced
    /// by `virtual_point` and strips trailing `".0..."` fractions; for `xs:nonNegativeInteger` and
    /// unsigned machine integers, rejects negative non-zero values.
    ///
    /// # Arguments
    ///
    /// * `is_neg` - Sign flag from the packed sign nibble (`false` for unsigned/BCD).
    /// * `digits` - Normalized unsigned ASCII decimal digits (no leading zeros except `"0"`).
    /// * `simple_type` - Target XSD simple type governing range checks and `DfdlValue` variant.
    /// * `virtual_point` - Raw `dfdl:binaryDecimalVirtualPoint` (effective only for `xs:decimal`).
    /// * `err_prefix` - Context prefix prepended to parse error messages (e.g. `"Parse Error: "`).
    ///
    /// # Returns
    ///
    /// Typed `DfdlValue` matching `simple_type`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` when a negative value targets an unsigned type, when
    /// `virtual_point` leaves a non-zero fractional part for an integer type, or when the
    /// integer magnitude overflows the target machine width.
    ///
    /// # Type Coercion Matrix
    ///
    /// ```text
    /// simple_type                       | virtual_point | negative? | DfdlValue variant
    /// ----------------------------------+---------------+-----------+-------------------
    /// Decimal                           | applied       | allowed   | Decimal(String)
    /// Integer                           | 0 (no frac)   | allowed   | Decimal(String)
    /// NonNegativeInteger                | 0 (no frac)   | Parse Err | Decimal(String)
    /// Byte / Short / Int / Long         | 0             | allowed   | Byte / Short / Int / Long
    /// UnsignedByte..UnsignedLong        | 0             | Parse Err | UnsignedByte..UnsignedLong
    /// ```
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
    /// * [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
    /// * [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    pub(super) fn decimal_digits_to_dfdl_value(
        is_neg: bool,
        digits: &str,
        simple_type: DfdlSimpleType,
        virtual_point: i32,
        err_prefix: &str,
    ) -> DFDLResult<DfdlValue> {
        // Attach '-' only for strictly negative non-zero magnitudes (never produce "-0").
        let signed_str = if is_neg && digits != "0" {
            alloc::format!("-{}", digits)
        } else {
            alloc::string::ToString::to_string(digits)
        };
        // Only `xs:decimal` honors `binaryDecimalVirtualPoint`; other types resolve to 0.
        let eff_vp = dfdl_core::util::effective_virtual_point(simple_type, virtual_point);
        // Arbitrary-precision string-backed XSD types bypass 64/128-bit integer parsing.
        if matches!(
            simple_type,
            DfdlSimpleType::Decimal
                | DfdlSimpleType::Integer
                | DfdlSimpleType::NonNegativeInteger
                | DfdlSimpleType::String
        ) {
            // Apply virtual decimal point shift (identity for `Integer` / `NonNegativeInteger` / `String`).
            let formatted = Self::format_virtual_decimal_str(&signed_str, eff_vp)?;
            // Enforce non-negativity invariant for `xs:nonNegativeInteger`.
            if simple_type == DfdlSimpleType::NonNegativeInteger && formatted.starts_with('-') {
                return Err(DFDLError::parse(
                    dfdl_core::ParseKind::ValueOutOfRange,
                    &alloc::format!(
                        "{}Value {} is negative, out of range for type xs:nonNegativeInteger",
                        err_prefix,
                        formatted
                    ),
                ));
            }
            // Strip exact `.0+` suffixes for integral XSD types and reject non-zero fractions.
            if matches!(
                simple_type,
                DfdlSimpleType::Integer | DfdlSimpleType::NonNegativeInteger
            ) {
                if let Some((int_part, frac_part)) = formatted.split_once('.') {
                    // Reject any non-zero fractional digit for integer-typed elements.
                    if !frac_part.chars().all(|c| c == '0') {
                        return Err(DFDLError::parse(
                            dfdl_core::ParseKind::ConversionFailed,
                            &alloc::format!(
                                "{}Value {} is not a valid {}",
                                err_prefix,
                                formatted,
                                simple_type.xsd_name()
                            ),
                        ));
                    }
                    // Emit pure integer part without decimal point.
                    return Ok(DfdlValue::Decimal(alloc::string::ToString::to_string(
                        int_part,
                    )));
                }
            }
            // Return normalized decimal/integer/string representation as `DfdlValue::Decimal`.
            return Ok(DfdlValue::Decimal(formatted));
        }

        // Resolve canonical XSD type name for range diagnostic messages.
        let xsd_type_name = match simple_type {
            DfdlSimpleType::Long => "xs:long",
            DfdlSimpleType::Int => "xs:int",
            DfdlSimpleType::Short => "xs:short",
            DfdlSimpleType::Byte => "xs:byte",
            DfdlSimpleType::UnsignedLong => "xs:unsignedLong",
            DfdlSimpleType::UnsignedInt => "xs:unsignedInt",
            DfdlSimpleType::UnsignedShort => "xs:unsignedShort",
            DfdlSimpleType::UnsignedByte => "xs:unsignedByte",
            _ => "integer",
        };
        // Parse into `i128` first so signed narrow bounds checks emit consistent diagnostics.
        let parse_signed_i128 = || -> DFDLResult<i128> {
            signed_str.parse::<i128>().map_err(|_| {
                DFDLError::parse(
                    dfdl_core::ParseKind::ValueOutOfRange,
                    &alloc::format!(
                        "{}Value {} out of range for type {}",
                        err_prefix,
                        signed_str,
                        xsd_type_name
                    ),
                )
            })
        };
        // Reject negative magnitudes before parsing into `u64` for unsigned XSD types.
        let parse_unsigned_u64 = || -> DFDLResult<u64> {
            if is_neg && digits != "0" {
                return Err(DFDLError::parse(
                    dfdl_core::ParseKind::ValueOutOfRange,
                    &alloc::format!(
                        "{}Value {} is negative, out of range for type {}",
                        err_prefix,
                        signed_str,
                        xsd_type_name
                    ),
                ));
            }
            digits.parse::<u64>().map_err(|_| {
                DFDLError::parse(
                    dfdl_core::ParseKind::ValueOutOfRange,
                    &alloc::format!(
                        "{}Value {} out of range for type {}",
                        err_prefix,
                        signed_str,
                        xsd_type_name
                    ),
                )
            })
        };

        // Narrow parsed magnitude to the exact signed or unsigned XSD integer bit width.
        match simple_type {
            // 64-bit signed integer (`-2^63 ..= 2^63 - 1`).
            DfdlSimpleType::Long => i64::try_from(parse_signed_i128()?)
                .map(DfdlValue::Long)
                .map_err(|_| {
                    DFDLError::parse(
                        dfdl_core::ParseKind::ValueOutOfRange,
                        &alloc::format!(
                            "{}Value {} out of range for type xs:long",
                            err_prefix,
                            signed_str
                        ),
                    )
                }),
            // 32-bit signed integer (`-2^31 ..= 2^31 - 1`).
            DfdlSimpleType::Int => i32::try_from(parse_signed_i128()?)
                .map(DfdlValue::Int)
                .map_err(|_| {
                    DFDLError::parse(
                        dfdl_core::ParseKind::ValueOutOfRange,
                        &alloc::format!(
                            "{}Value {} out of range for type xs:int",
                            err_prefix,
                            signed_str
                        ),
                    )
                }),
            // 16-bit signed integer (`-32768 ..= 32767`).
            DfdlSimpleType::Short => i16::try_from(parse_signed_i128()?)
                .map(DfdlValue::Short)
                .map_err(|_| {
                    DFDLError::parse(
                        dfdl_core::ParseKind::ValueOutOfRange,
                        &alloc::format!(
                            "{}Value {} out of range for type xs:short",
                            err_prefix,
                            signed_str
                        ),
                    )
                }),
            // 8-bit signed integer (`-128 ..= 127`).
            DfdlSimpleType::Byte => i8::try_from(parse_signed_i128()?)
                .map(DfdlValue::Byte)
                .map_err(|_| {
                    DFDLError::parse(
                        dfdl_core::ParseKind::ValueOutOfRange,
                        &alloc::format!(
                            "{}Value {} out of range for type xs:byte",
                            err_prefix,
                            signed_str
                        ),
                    )
                }),
            // 64-bit unsigned integer (`0 ..= 2^64 - 1`).
            DfdlSimpleType::UnsignedLong => Ok(DfdlValue::UnsignedLong(parse_unsigned_u64()?)),
            // 32-bit unsigned integer (`0 ..= 2^32 - 1`).
            DfdlSimpleType::UnsignedInt => u32::try_from(parse_unsigned_u64()?)
                .map(DfdlValue::UnsignedInt)
                .map_err(|_| {
                    DFDLError::parse(
                        dfdl_core::ParseKind::ValueOutOfRange,
                        &alloc::format!(
                            "{}Value {} out of range for type xs:unsignedInt",
                            err_prefix,
                            signed_str
                        ),
                    )
                }),
            // 16-bit unsigned integer (`0 ..= 65535`).
            DfdlSimpleType::UnsignedShort => u16::try_from(parse_unsigned_u64()?)
                .map(DfdlValue::UnsignedShort)
                .map_err(|_| {
                    DFDLError::parse(
                        dfdl_core::ParseKind::ValueOutOfRange,
                        &alloc::format!(
                            "{}Value {} out of range for type xs:unsignedShort",
                            err_prefix,
                            signed_str
                        ),
                    )
                }),
            // 8-bit unsigned integer (`0 ..= 255`).
            DfdlSimpleType::UnsignedByte => u8::try_from(parse_unsigned_u64()?)
                .map(DfdlValue::UnsignedByte)
                .map_err(|_| {
                    DFDLError::parse(
                        dfdl_core::ParseKind::ValueOutOfRange,
                        &alloc::format!(
                            "{}Value {} out of range for type xs:unsignedByte",
                            err_prefix,
                            signed_str
                        ),
                    )
                }),
            // Fallback for any unexpected non-numeric simple type: narrow via `i64`.
            _ => i64::try_from(parse_signed_i128()?)
                .map(DfdlValue::Long)
                .map_err(|_| {
                    DFDLError::parse(
                        dfdl_core::ParseKind::ValueOutOfRange,
                        &alloc::format!("{}Value {} out of range", err_prefix, signed_str),
                    )
                }),
        }
    }

    /// Parses a binary scalar value using a single exhaustive `PhysicalCodecPlan` dispatch.
    ///
    /// Serves as the main entry point from the parser engine for `representation="binary"`
    /// simple elements. Resolves effective length units (`endOfParent` forces `Bits`),
    /// computes requested bit length from `dynamic_len`, classifies static vs. runtime
    /// length error kinds, validates DFDL framing/bit-width constraints, resolves both schema
    /// byte order (`eff_byte_order`) and bit-order-adjusted integer byte order
    /// (`int_byte_order`), unwraps any `PhysicalCodecPlan::RepType` wrapper to its underlying
    /// wire codec plan, and dispatches to the specialized binary decoder.
    ///
    /// # Arguments
    ///
    /// * `plan` - Precomputed `PhysicalCodecPlan` (or `RepType` wrapper) for the element.
    /// * `simple_type` - Logical `DfdlSimpleType` of the element (preserved for `RepType`
    ///   and float/double distinction).
    /// * `term` - Resolved `SemanticTerm` with framing, binary format, and calendar plans.
    /// * `dynamic_len` - Evaluated length in `term.framing.length_units` (or `None` for
    ///   implicit/delimited/`endOfParent` framing).
    ///
    /// # Returns
    ///
    /// Decoded `DfdlValue` corresponding to `plan` and `simple_type`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` for invalid static framing/length rules or
    /// `DFDLErrorKind::Parse` for invalid runtime lengths, malformed binary encodings, or EOF.
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
    /// * [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140)
    /// * [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
    /// * [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
    ///
    /// # Preconditions and Ordering Invariants
    ///
    /// ```text
    /// 1. `validate_binary_length_constraints` runs BEFORE any bits are consumed from `self.reader`.
    /// 2. `int_byte_order` cancels double-reversal under `BitOrder::LeastSignificantBitFirst`.
    /// 3. `RepType` unwraps to its inner `wire_plan` while preserving logical `simple_type`.
    /// ```
    pub(crate) fn parse_binary_value_with_plan(
        &mut self,
        plan: &dfdl_sir::semantic::PhysicalCodecPlan,
        simple_type: DfdlSimpleType,
        term: &SemanticTerm,
        dynamic_len: Option<usize>,
    ) -> DFDLResult<DfdlValue> {
        use dfdl_sir::semantic::PhysicalCodecPlan;

        // `endOfParent` always measures remaining parent scope in bits.
        let eff_units = if term.framing.length_kind == LengthKind::EndOfParent {
            LengthUnits::Bits
        } else {
            term.framing.length_units
        };
        // Convert explicit/evaluated length into bit count (chars default to 8 bits here;
        // string/calendar paths handle multi-byte/sub-byte character counts separately).
        let requested_bits_opt = dynamic_len.map(|len| match eff_units {
            LengthUnits::Bits => len,
            LengthUnits::Bytes | LengthUnits::Characters => len.saturating_mul(8),
        });
        // Classify whether an out-of-range length stems from runtime input or static schema.
        let runtime_or_prefixed_len = term.framing.length_kind == LengthKind::Prefixed
            || term.framing.length_kind == LengthKind::EndOfParent
            || term.framing.has_dynamic_length
            || self
                .core
                .schema
                .term_expr_ast(term.id, dfdl_sir::semantic::ExprOrigin::Length)
                .is_some();
        let rt_len_err_kind = if runtime_or_prefixed_len {
            DFDLErrorKind::Parse
        } else {
            DFDLErrorKind::SchemaDefinition
        };

        // Enforce DFDL lengthKind, lengthUnits, and integer/boolean bit-width invariants first.
        self.validate_binary_length_constraints(
            simple_type,
            term,
            requested_bits_opt,
            rt_len_err_kind,
        )?;

        // Compute both the schema byte order (for multi-byte strings/calendars/>64-bit decimals)
        // and the BitOrder-compensated integer byte order (for <=64-bit BitReader reads).
        let eff_byte_order = self.eff_byte_order_sir(term);
        let int_byte_order = dfdl_kernel::shared::binary_scalar::effective_int_byte_order_parse(
            eff_byte_order,
            self.reader.bit_order(),
        );

        // Unwrap `RepType` so enumeration/simple-type wrappers parse using their physical wire plan.
        let wire_plan = match plan {
            PhysicalCodecPlan::RepType { wire_plan, .. } => wire_plan.as_ref(),
            other => other,
        };
        // Exhaustively dispatch to the specialized binary codec for `wire_plan`.
        match wire_plan {
            // IBM Comp-3 packed decimal or IBM 4690 packed decimal.
            PhysicalCodecPlan::BinaryPacked {
                simple_type: st, ..
            } => {
                self.parse_binary_packed_number(*st, term, dynamic_len, eff_units, rt_len_err_kind)
            }
            // Unsigned Binary Coded Decimal (2 digits per octet).
            PhysicalCodecPlan::BinaryBcd {
                simple_type: st, ..
            } => self.parse_binary_bcd_number(*st, term, dynamic_len),
            // Fixed-width 1..=64-bit signed or unsigned standard binary integer.
            PhysicalCodecPlan::BinaryStandardInt {
                simple_type: st, ..
            } => self.parse_binary_standard_int(*st, requested_bits_opt, int_byte_order),
            // 1..=32-bit binary boolean compared against optional true/false reps.
            PhysicalCodecPlan::BinaryBoolean { .. } => {
                self.parse_binary_boolean(term, requested_bits_opt, int_byte_order, rt_len_err_kind)
            }
            // 32-bit float or 64-bit double (IEEE-754 or IBM 390 hex float).
            PhysicalCodecPlan::BinaryFloat { .. } => self.parse_binary_float_or_double(
                simple_type,
                term,
                requested_bits_opt,
                int_byte_order,
                runtime_or_prefixed_len,
            ),
            // Opaque binary octet sequence (`xs:hexBinary`).
            PhysicalCodecPlan::BinaryHex { .. } => {
                self.parse_binary_hex_binary(term, dynamic_len, eff_units)
            }
            // Sub-byte or byte-oriented string payload (including text fallback plans routed here).
            PhysicalCodecPlan::BinaryString { .. }
            | PhysicalCodecPlan::TextString { .. }
            | PhysicalCodecPlan::TextNumber { .. }
            | PhysicalCodecPlan::TextBoolean { .. }
            | PhysicalCodecPlan::TextCalendar { .. }
            | PhysicalCodecPlan::TextHexBinary { .. } => {
                self.parse_binary_string(term, dynamic_len)
            }
            // Arbitrary-width `xs:decimal` / `xs:integer` / `xs:nonNegativeInteger` (including >64 bits).
            PhysicalCodecPlan::BinaryDecimalOrBigInt {
                simple_type: st, ..
            } => self.parse_binary_decimal_or_integer(
                *st,
                term,
                dynamic_len,
                requested_bits_opt,
                (eff_byte_order, int_byte_order),
            ),
            // Binary epoch (`binarySeconds`/`binaryMilliseconds`) or packed/BCD calendar.
            PhysicalCodecPlan::BinaryCalendar {
                simple_type: st, ..
            } => self.parse_binary_calendar(
                *st,
                term,
                dynamic_len,
                eff_units,
                runtime_or_prefixed_len,
            ),
            PhysicalCodecPlan::RepType { .. } => {
                // Already unwrapped to `wire_plan` above.
                self.parse_binary_string(term, dynamic_len)
            }
        }
    }

    /// Validates DFDL framing and bit-length constraints for binary-represented simple types.
    ///
    /// Enforces four categories of DFDL 1.0 constraints before reading from `BitReader`:
    /// 1. `lengthUnits="characters"` with `explicit`/`prefixed` length is only permitted for
    ///    `xs:string` under `representation="binary"`.
    /// 2. `lengthKind="pattern"` in binary representation is restricted to `xs:string` and
    ///    `xs:hexBinary`.
    /// 3. `lengthKind="delimited"` and `lengthKind="endOfParent"` are disallowed for binary
    ///    `xs:float`, `xs:double`, `xs:boolean`, and `binaryNumberRep="binary"` numbers.
    /// 4. Explicit/runtime bit-width bounds for `binaryNumberRep="binary"` integers
    ///    (`1..=max_bits`, `>= 2` bits for signed integers when 1-bit signed integers are
    ///    disallowed) and `xs:boolean` (`1..=32` bits).
    ///
    /// # Arguments
    ///
    /// * `simple_type` - Primitive XSD simple type being parsed.
    /// * `term` - Resolved `SemanticTerm` with framing and `BinaryFormatPlan`.
    /// * `requested_bits_opt` - Requested length in bits when known from `dynamic_len`.
    /// * `rt_len_err_kind` - Error kind (`Parse` vs `SchemaDefinition`) for boolean length checks.
    ///
    /// # Returns
    ///
    /// `Ok(())` when all framing and length invariants hold.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` for illegal property combinations or invalid
    /// static lengths, and `DFDLErrorKind::Parse` for invalid dynamic/prefixed bit widths.
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147)
    /// * [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
    /// * [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
    /// * [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172)
    ///
    /// # Bit-Width Matrix (`binaryNumberRep="binary"`)
    ///
    /// ```text
    /// Type                              | Min bits (strict) | Max bits
    /// ----------------------------------+-------------------+---------
    /// xs:byte / xs:unsignedByte         | 2 / 1             | 8
    /// xs:short / xs:unsignedShort       | 2 / 1             | 16
    /// xs:int / xs:unsignedInt           | 2 / 1             | 32
    /// xs:long / xs:unsignedLong         | 2 / 1             | 64
    /// xs:integer / xs:decimal           | 2 (if signed) / 1 | unbounded
    /// xs:nonNegativeInteger             | 1                 | unbounded
    /// xs:boolean                        | 1                 | 32
    /// ```
    pub(super) fn validate_binary_length_constraints(
        &self,
        simple_type: DfdlSimpleType,
        term: &SemanticTerm,
        requested_bits_opt: Option<usize>,
        rt_len_err_kind: DFDLErrorKind,
    ) -> DFDLResult<()> {
        // P5: Surface any lazily deferred static binary length/rep SDE first.
        self.core.schema.check_deferred_sde(term.id, true)?;
        let bin_fmt = term.binary_format(self.core.schema);
        let bin_num_rep = bin_fmt.map_or_else(Default::default, |b| b.binary_number_rep);
        let decimal_signed = bin_fmt.is_none_or(|b| b.decimal_signed);
        let is_runtime_len = term.framing.length_kind == LengthKind::Prefixed
            || term.framing.has_dynamic_length
            || self
                .core
                .schema
                .term_expr_ast(term.id, dfdl_sir::semantic::ExprOrigin::Length)
                .is_some();
        let is_bin_num = dfdl_core::util::is_binary_number_type(simple_type);
        let is_float_or_bool = matches!(
            simple_type,
            DfdlSimpleType::Float | DfdlSimpleType::Double | DfdlSimpleType::Boolean
        );
        let eff_signed = dfdl_core::util::effective_binary_signed(simple_type, decimal_signed);
        let (eff_err_kind, eff_prefix) = if is_bin_num && bin_num_rep == BinaryNumberRep::Binary {
            if is_runtime_len {
                (DFDLErrorKind::Parse, "Parse Error")
            } else {
                (DFDLErrorKind::SchemaDefinition, "Schema Definition Error")
            }
        } else if rt_len_err_kind == DFDLErrorKind::Parse {
            (DFDLErrorKind::Parse, "Parse Error")
        } else {
            (DFDLErrorKind::SchemaDefinition, "Schema Definition Error")
        };
        dfdl_kernel::shared::binary_scalar::validate_binary_length_constraints_core(
            &dfdl_kernel::shared::binary_scalar::BinaryLengthConstraintInput {
                simple_type: Some(simple_type),
                is_string_type: simple_type == DfdlSimpleType::String,
                is_hex_binary: simple_type == DfdlSimpleType::HexBinary,
                is_binary_num: is_bin_num,
                is_float_or_bool,
                eff_len_kind: term.framing.length_kind,
                length_units: term.framing.length_units,
                binary_number_rep: bin_num_rep,
                requested_bits_opt,
                eff_signed,
                disallow_signed_1bit: self.core.schema.disallow_signed_integer_length_1bit(),
                rt_len_err_kind: eff_err_kind,
                rt_len_prefix: eff_prefix,
            },
        )
    }

    /// Parses a binary calendar element (`xs:date`, `xs:time`, or `xs:dateTime`).
    ///
    /// Supports all five DFDL `dfdl:binaryCalendarRep` modes:
    /// - `BinarySeconds` (`32` bits) and `BinaryMilliseconds` (`64` bits): restricted to
    ///   `xs:dateTime` without `delimited`/`endOfParent`/`pattern` framing; decoded via
    ///   `parse_binary_seconds_or_millis_plan` using the resolved byte order.
    /// - `Packed`, `Bcd`, and `Ibm4690Packed`: require `calendarPatternKind="explicit"` and
    ///   non-implicit length; read into a 64-byte stack buffer (spilling to `Vec<u8>` only
    ///   above 64 bytes), decode nibbles into an ASCII digit string (with a stack fast path
    ///   for `Bcd <= 32` bytes), and parse against the calendar pattern via
    ///   `parse_calendar_from_digits_sir`.
    ///
    /// # Arguments
    ///
    /// * `simple_type` - `DfdlSimpleType::DateTime`, `Date`, or `Time`.
    /// * `term` - Resolved `SemanticTerm` carrying `CalendarPlan`, framing, and `BinaryFormatPlan`.
    /// * `dynamic_len` - Explicit/evaluated length in `eff_units`, or `None` for implicit/delimited.
    /// * `eff_units` - Effective length units (`Bits` for `endOfParent`, else `term.framing.length_units`).
    /// * `runtime_or_prefixed_len` - `true` if length is dynamic/prefixed/`endOfParent`.
    ///
    /// # Returns
    ///
    /// `DfdlValue::DateTime`, `DfdlValue::Date`, or `DfdlValue::Time` holding canonical ISO-8601 text.
    ///
    /// # Errors
    ///
    /// * `DFDLErrorKind::SchemaDefinition` for invalid `binaryCalendarRep` / `simple_type` /
    ///   `lengthKind` / `calendarPatternKind` combinations or static bit-length violations.
    /// * `DFDLErrorKind::Parse` for invalid packed/BCD nibbles, negative packed calendars,
    ///   pattern mismatch, runtime bit-length violations, or EOF.
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175)
    ///
    /// # Supported `binaryCalendarRep` Modes
    ///
    /// ```text
    /// binarySeconds       -> 32-bit signed epoch seconds (xs:dateTime only)
    /// binaryMilliseconds  -> 64-bit signed epoch millis  (xs:dateTime only)
    /// packed              -> Comp-3 packed digits + positive/unsigned sign nibble
    /// ibm4690Packed       -> IBM 4690 nibbles (optional leading 0xF padding)
    /// bcd                 -> unsigned BCD nibbles (2 digits/byte, stack fast path <= 32B)
    /// ```
    ///
    /// # Examples
    ///
    /// ```text
    /// binarySeconds (BE 0x00000000, epoch 1970-01-01T00:00:00Z) -> "1970-01-01T00:00:00Z"
    /// bcd (pattern="yyyyMMdd", bytes=[0x20, 0x26, 0x04, 0x15])   -> "2026-04-15"
    /// packed (pattern="HHmmss", bytes=[0x12, 0x34, 0x56, 0x0C]) -> "12:34:56"
    /// ```
    pub(crate) fn parse_binary_calendar(
        &mut self,
        simple_type: DfdlSimpleType,
        term: &SemanticTerm,
        dynamic_len: Option<usize>,
        eff_units: LengthUnits,
        runtime_or_prefixed_len: bool,
    ) -> DFDLResult<DfdlValue> {
        let rt_len_err_kind = if runtime_or_prefixed_len {
            DFDLErrorKind::Parse
        } else {
            DFDLErrorKind::SchemaDefinition
        };
        let rt_prefix = if runtime_or_prefixed_len {
            "Parse Error"
        } else {
            "Schema Definition Error"
        };
        // P5: Surface any lazily deferred static binary calendar framing SDE first.
        self.core.schema.check_deferred_sde(term.id, true)?;
        let cal = term.calendar_plan(self.core.schema);
        // Default `binaryCalendarRep` per DFDL 1.0 §13.11.2 is `packed` (via `Default`).
        let cal_rep = cal.map_or_else(Default::default, |c| c.binary_rep);
        dfdl_kernel::shared::calendar::binary::validate_binary_calendar_framing(
            &dfdl_kernel::shared::calendar::binary::BinaryCalendarFramingInput {
                cal_opt: cal,
                cal_rep,
                simple_type: Some(simple_type),
                eff_len_kind: term.framing.length_kind,
                length_units: term.framing.length_units,
                eff_units,
                explicit_len_opt: dynamic_len,
                rt_len_err_kind,
                rt_len_prefix: rt_prefix,
            },
        )?;

        // Small-buffer optimization: avoid heap allocation for calendar payloads <= 64 bytes.
        let mut small_bytes = [0u8; 64];
        let mut small_len: usize = 0;
        let mut heap_bytes: Vec<u8> = Vec::new();
        let mut use_heap = false;
        // Appends a byte into the 64-byte stack buffer, spilling to `heap_bytes` on overflow.
        let push_byte = |b: u8,
                         small_bytes: &mut [u8; 64],
                         small_len: &mut usize,
                         heap_bytes: &mut Vec<u8>,
                         use_heap: &mut bool|
         -> DFDLResult<()> {
            // Fast path: write directly into fixed stack buffer until all 64 slots are full.
            if !*use_heap {
                if let Some(slot) = small_bytes.get_mut(*small_len) {
                    *slot = b;
                    *small_len = small_len.saturating_add(1);
                    return Ok(());
                }
                // Spill the 64 stack bytes into `heap_bytes` once capacity is exceeded.
                for &sb in small_bytes.iter() {
                    try_push(heap_bytes, sb)?;
                }
                *use_heap = true;
            }
            // Spilled path: append subsequent bytes onto the heap-backed vector.
            try_push(heap_bytes, b)
        };
        // Tracks whether bit-length was `8k + 4` so decoders skip the synthetic high nibble of byte 0.
        let mut odd_nibbles = false;
        if let Some(l) = dynamic_len {
            // Packed/BCD length rules already validated by `validate_binary_calendar_framing`.
            // Convert `dynamic_len` into total bit count and check stream availability upfront.
            let needed_bits = match eff_units {
                LengthUnits::Bits => l,
                _ => l.saturating_mul(8),
            };
            // Reject truncated inputs before advancing the `BitReader`.
            if self.reader.available_bits() < needed_bits {
                return Err(self.reader.insufficient_bits_err(needed_bits));
            }
            if eff_units == LengthUnits::Bits && !needed_bits.is_multiple_of(8) {
                // 8k + 4 bits (odd nibble count): read leading 4-bit nibble first without
                // over-reading 4 extra stream bits, and skip its dummy high 0-nibble below.
                odd_nibbles = true;
                let lead = self.read_binary_bits(4)? as u8;
                // Store the single leading nibble in the low 4 bits of synthetic byte 0.
                push_byte(
                    lead & 0x0F,
                    &mut small_bytes,
                    &mut small_len,
                    &mut heap_bytes,
                    &mut use_heap,
                )?;
            }
            // Read the remaining whole octets into the stack/heap buffer.
            let full_bytes = needed_bits / 8;
            for _ in 0..full_bytes {
                let b = self.read_binary_bits(8)? as u8;
                push_byte(
                    b,
                    &mut small_bytes,
                    &mut small_len,
                    &mut heap_bytes,
                    &mut use_heap,
                )?;
            }
        } else if term.framing.length_kind == LengthKind::Implicit
            && matches!(
                cal_rep,
                BinaryCalendarRep::BinarySeconds | BinaryCalendarRep::BinaryMilliseconds
            )
        {
            // Implicit `binarySeconds` (4 bytes) / `binaryMilliseconds` (8 bytes).
            let len_bytes = if cal_rep == BinaryCalendarRep::BinarySeconds {
                4usize
            } else {
                8usize
            };
            // Verify all 32 or 64 bits remain in the bitstream.
            let needed_bits = len_bytes.saturating_mul(8);
            if self.reader.available_bits() < needed_bits {
                return Err(self.reader.insufficient_bits_err(needed_bits));
            }
            // Consume the fixed 4-byte or 8-byte epoch timestamp payload.
            for _ in 0..len_bytes {
                let b = self.read_binary_bits(8)? as u8;
                push_byte(
                    b,
                    &mut small_bytes,
                    &mut small_len,
                    &mut heap_bytes,
                    &mut use_heap,
                )?;
            }
        } else {
            // `endOfParent` binary calendars read straight to parent boundary / EOF without
            // scanning for text delimiters (DFDL §12.3.7).
            let is_end_of_parent = term.framing.length_kind == LengthKind::EndOfParent;
            let static_term_lit = if is_end_of_parent {
                None
            } else {
                self.core.schema.static_delim_raw(term.framing.terminator)
            };
            loop {
                let mut matched_in_scope = false;
                if !is_end_of_parent {
                    // Prefer matching the element's own static terminator before enclosing delimiters.
                    if let Some(t) = static_term_lit {
                        if !t.is_empty() && self.peek_literal_delimiter(t) {
                            matched_in_scope = true;
                        }
                    }
                    // Fall back to enclosing in-scope delimiters if element terminator did not match.
                    if !matched_in_scope && self.peek_any_in_scope_delimiter() {
                        matched_in_scope = true;
                    }
                }
                // Terminate octet scan cleanly before consuming delimiter bytes.
                if matched_in_scope {
                    break;
                }
                // Stop gracefully at EOF when scanning delimited/endOfParent payloads.
                let Ok(b) = self.read_binary_bits(8) else {
                    break;
                };
                push_byte(
                    b as u8,
                    &mut small_bytes,
                    &mut small_len,
                    &mut heap_bytes,
                    &mut use_heap,
                )?;
            }
        }
        // Borrow either the spilled heap vector or the inline stack buffer slice.
        let bytes: &[u8] = if use_heap {
            &heap_bytes
        } else {
            small_bytes.get(..small_len).unwrap_or(&[])
        };

        // Decode extracted payload into canonical XML Schema date/time/dateTime string.
        let s = match cal_rep {
            BinaryCalendarRep::Packed => {
                // Decode Comp-3 packed nibbles (rejecting negative signs) and match calendar pattern.
                let bin_fmt = term.binary_format(self.core.schema);
                let digits =
                    Self::decode_packed_calendar_digits(bytes, odd_nibbles, bin_fmt, simple_type)?;
                self.parse_calendar_from_digits_sir(&digits, term, simple_type)?
            }
            BinaryCalendarRep::Ibm4690Packed => {
                // Decode IBM 4690 packed nibbles (stripping leading `0xF` pads) and match pattern.
                let digits = Self::decode_ibm4690_calendar_digits(bytes, odd_nibbles, simple_type)?;
                self.parse_calendar_from_digits_sir(&digits, term, simple_type)?
            }
            BinaryCalendarRep::Bcd => {
                // Use zero-allocation stack digit buffer for typical <= 32-byte (<= 64-digit) BCD dates.
                let mut stack_digits = [0u8; 64];
                if bytes.len() <= 32 {
                    let digit_len = Self::decode_bcd_calendar_digits_stack(
                        bytes,
                        odd_nibbles,
                        simple_type,
                        &mut stack_digits,
                    )?;
                    // Convert ASCII digit bytes `'0'..='9'` in `stack_digits` to `&str` without copying.
                    let digit_slice =
                        core::str::from_utf8(stack_digits.get(..digit_len).unwrap_or(&[]))
                            .map_err(|_| {
                                DFDLError::parse_static(
                                    dfdl_core::ParseKind::InvalidPackedNibble,
                                    "Parse Error: Invalid ASCII BCD digit byte",
                                )
                            })?;
                    self.parse_calendar_from_digits_sir(digit_slice, term, simple_type)?
                } else {
                    // Heap fallback for unusually long (> 32-byte) BCD calendar fields.
                    let digits = Self::decode_bcd_calendar_digits(bytes, odd_nibbles, simple_type)?;
                    self.parse_calendar_from_digits_sir(&digits, term, simple_type)?
                }
            }
            BinaryCalendarRep::BinarySeconds | BinaryCalendarRep::BinaryMilliseconds => {
                // Decode signed epoch offset in seconds/milliseconds relative to `binaryCalendarEpoch`.
                let eff_bo = self.eff_byte_order_sir(term);
                Self::parse_binary_seconds_or_millis_plan(bytes, cal, simple_type, eff_bo)?
            }
        };
        // Wrap canonical ISO-8601 calendar string in the requested `DfdlValue` variant.
        match simple_type {
            DfdlSimpleType::DateTime => {
                // Apply opt-in millisecond truncation when `truncate_datetime_to_millis` is enabled.
                let dt_str = if self.options.truncate_datetime_to_millis {
                    dfdl_core::infoset::iso_calendar::try_truncate_iso_datetime_to_millis(&s)?
                } else {
                    s
                };
                Ok(DfdlValue::DateTime(
                    dfdl_core::infoset::CalendarDateTime::from(dt_str),
                ))
            }
            DfdlSimpleType::Date => Ok(DfdlValue::Date(dfdl_core::infoset::CalendarDate::from(s))),
            _ => Ok(DfdlValue::Time(dfdl_core::infoset::CalendarTime::from(s))),
        }
    }

    /// Decodes IBM Comp-3 packed decimal bytes into an ASCII digit string for calendar parsing.
    ///
    /// Preserves leading zeros (unlike numeric packed decoding) because calendar pattern fields
    /// such as `yyyyMMdd` and `HHmmss` are positionally matched by digit count. Validates every
    /// digit nibble (`0..=9`), validates the trailing sign nibble via
    /// `validate_packed_sign_nibble`, and rejects negative packed numbers since calendar digit
    /// strings cannot carry a negative sign. When `odd_nibbles` is `true`, skips the synthetic
    /// high `0` nibble of `bytes[0]`.
    ///
    /// # Arguments
    ///
    /// * `bytes` - Packed calendar bytes (at least 1 byte; `bytes[0]` high nibble ignored if `odd_nibbles`).
    /// * `odd_nibbles` - `true` when bit length was `8k + 4` and `bytes[0]` holds a dummy high nibble.
    /// * `bin_fmt` - Optional `BinaryFormatPlan` supplying `binary_packed_sign_codes` and check policy.
    /// * `simple_type` - Target calendar type (`Date`, `Time`, or `DateTime`) for error messages.
    ///
    /// # Returns
    ///
    /// Unstripped ASCII decimal digit string (excluding the trailing sign nibble).
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` if `bytes` is empty, has zero digit nibbles, contains any
    /// non-BCD digit nibble (`> 9`), fails sign-nibble validation, or encodes a negative sign.
    ///
    /// # Examples
    ///
    /// ```text
    /// bytes = [0x20, 0x26, 0x0C], odd_nibbles = false -> "20260" (sign 0xC positive)
    /// bytes = [0x02, 0x60, 0x1C], odd_nibbles = true  -> "2601"  (byte[0] high 0x0 skipped)
    /// bytes = [0x20, 0x26, 0x0D], odd_nibbles = false -> Err(Parse) (negative sign 0xD)
    /// ```
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175)
    fn decode_packed_calendar_digits(
        bytes: &[u8],
        odd_nibbles: bool,
        bin_fmt: Option<&BinaryFormatPlan>,
        simple_type: DfdlSimpleType,
    ) -> DFDLResult<String> {
        // Reject empty packed calendar byte slice upfront.
        if bytes.is_empty() {
            return Err(DFDLError::parse_static(
                dfdl_core::ParseKind::InvalidPackedNibble,
                "Parse Error: Cannot parse calendar from empty packed bytes",
            ));
        }
        let mut digits = String::with_capacity(bytes.len().saturating_mul(2));
        // Track whether all decimal digits are 0 for `zero` sign-code validation.
        let mut all_zero = true;
        let mut sign_nibble = 0u8;
        for (i, &b) in bytes.iter().enumerate() {
            // Extract big-endian nibbles: high digit first, low digit/sign second.
            let high = (b >> 4) & 0x0F;
            let low = b & 0x0F;
            if i.saturating_add(1) == bytes.len() {
                // Final byte: high nibble is the last digit (unless 1-nibble `odd_nibbles`), low nibble is sign.
                if !odd_nibbles || i > 0 {
                    if high > 9 {
                        return Err(DFDLError::parse_static(
                            dfdl_core::ParseKind::InvalidPackedNibble,
                            "Parse Error: Invalid high nibble in packed calendar sign byte",
                        ));
                    }
                    if high != 0 {
                        all_zero = false;
                    }
                    digits.push((b'0'.saturating_add(high)) as char);
                }
                // Save trailing low nibble for sign-code policy validation after the loop.
                sign_nibble = low;
            } else {
                // Non-final byte: both nibbles (except synthetic `bytes[0]` high nibble) are digits.
                if (!odd_nibbles || i > 0) && high > 9 {
                    return Err(DFDLError::parse_static(
                        dfdl_core::ParseKind::InvalidPackedNibble,
                        "Parse Error: Invalid nibble in packed calendar data",
                    ));
                }
                if low > 9 {
                    return Err(DFDLError::parse_static(
                        dfdl_core::ParseKind::InvalidPackedNibble,
                        "Parse Error: Invalid nibble in packed calendar data",
                    ));
                }
                // Update `all_zero` flag whenever a non-zero active digit nibble is seen.
                if (!odd_nibbles || i > 0) && high != 0 {
                    all_zero = false;
                }
                if low != 0 {
                    all_zero = false;
                }
                // Emit ASCII digit characters while skipping synthetic byte-0 high pad on odd nibbles.
                if !odd_nibbles || i > 0 {
                    digits.push((b'0'.saturating_add(high)) as char);
                }
                digits.push((b'0'.saturating_add(low)) as char);
            }
        }
        // Reject single-nibble payloads that carry only a sign nibble and no digits.
        if digits.is_empty() {
            return Err(DFDLError::parse_static(
                dfdl_core::ParseKind::InvalidPackedNibble,
                "Parse Error: Packed binary calendar must contain at least one digit nibble",
            ));
        }
        // Validate the trailing sign nibble and forbid negative values for calendars.
        let is_neg = dfdl_core::util::validate_packed_sign_nibble(
            sign_nibble,
            all_zero,
            bin_fmt.and_then(|b| b.binary_packed_sign_codes.as_deref()),
            bin_fmt.map_or_else(Default::default, |b| b.binary_number_check_policy),
            true,
        )?;
        // Calendar fields cannot represent negative packed magnitudes.
        if is_neg {
            let type_name = simple_type.xsd_name();
            return Err(DFDLError::parse(
                dfdl_core::ParseKind::InvalidPackedNibble,
                &alloc::format!(
                    "Parse Error: Unable to parse {} from negative packed number",
                    type_name
                ),
            ));
        }
        Ok(digits)
    }

    /// Decodes IBM 4690 packed bytes into an ASCII digit string for calendar parsing.
    ///
    /// Allows leading `0xF` padding nibbles before the first digit, preserves all decimal digit
    /// nibbles (`0..=9`), rejects `0xF` pad nibbles appearing after digits have begun, rejects any
    /// other non-digit nibble (`0xA..=0xE`, including sign nibbles), and skips the synthetic high
    /// nibble of `bytes[0]` when `odd_nibbles` is `true`.
    ///
    /// # Arguments
    ///
    /// * `bytes` - IBM 4690 packed calendar bytes.
    /// * `odd_nibbles` - `true` when bit length was `8k + 4` and `bytes[0]` holds a dummy high nibble.
    /// * `simple_type` - Target calendar type (`Date`, `Time`, or `DateTime`) for error messages.
    ///
    /// # Returns
    ///
    /// ASCII decimal digit string extracted after any leading `0xF` padding.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` if `0xF` appears after digits, any nibble in `0xA..=0xE`
    /// is encountered, or no decimal digits are present.
    ///
    /// # Examples
    ///
    /// ```text
    /// bytes = [0xFF, 0x20, 0x26], odd_nibbles = false -> "2026" (leading 0xF padding skipped)
    /// bytes = [0xF2, 0x02, 0x6F], odd_nibbles = false -> Err(Parse) (0xF after digits)
    /// ```
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175)
    fn decode_ibm4690_calendar_digits(
        bytes: &[u8],
        odd_nibbles: bool,
        simple_type: DfdlSimpleType,
    ) -> DFDLResult<String> {
        let type_name = simple_type.xsd_name();
        let mut digits = String::with_capacity(bytes.len().saturating_mul(2));
        // Track whether at least one decimal digit has appeared (terminating leading `0xF` padding).
        let mut saw_digits = false;
        for (i, &b) in bytes.iter().enumerate() {
            // Skip synthetic high nibble on byte 0 when total nibble count is odd.
            let nibbles = if odd_nibbles && i == 0 {
                [None, Some(b & 0x0F)]
            } else {
                [Some((b >> 4) & 0x0F), Some(b & 0x0F)]
            };
            for nib in nibbles.into_iter().flatten() {
                if nib == 0x0F {
                    // `0xF` is valid only as leading padding before any digit nibble.
                    if saw_digits {
                        return Err(DFDLError::parse(dfdl_core::ParseKind::InvalidPackedNibble,
                            &alloc::format!(
                                "Parse Error: Unable to parse {} from IBM 4690 packed calendar: unexpected 0xF pad nibble after digits",
                                type_name
                            ),
                        ));
                    }
                } else if nib <= 9 {
                    // Record valid decimal digit `0..=9`.
                    saw_digits = true;
                    digits.push(core::char::from_digit(u32::from(nib), 10).unwrap_or('0'));
                } else {
                    // Reject sign or invalid nibbles (`0xA..=0xE`) in IBM 4690 calendar fields.
                    return Err(DFDLError::parse(dfdl_core::ParseKind::InvalidPackedNibble,
                        &alloc::format!(
                            "Parse Error: Unable to parse {} from IBM 4690 packed calendar: invalid nibble",
                            type_name
                        ),
                    ));
                }
            }
        }
        // Reject all-padding or empty IBM 4690 calendar inputs.
        if !saw_digits {
            return Err(DFDLError::parse(dfdl_core::ParseKind::InvalidPackedNibble,
                &alloc::format!(
                    "Parse Error: Unable to parse {} from IBM 4690 packed calendar: no digits found",
                    type_name
                ),
            ));
        }
        Ok(digits)
    }

    /// Decodes up to 32 BCD calendar bytes into a caller-provided 64-byte ASCII stack buffer.
    ///
    /// Zero-allocation fast path for `decode_bcd_calendar_digits`: extracts high and low
    /// nibbles (`0..=9`) in big-endian order, skips the synthetic high nibble of `bytes[0]` when
    /// `odd_nibbles` is `true`, and writes ASCII digits `'0'..='9'` into `out`.
    ///
    /// # Arguments
    ///
    /// * `bytes` - BCD calendar bytes (`1..=32` bytes when called from `parse_binary_calendar`).
    /// * `odd_nibbles` - `true` when bit length was `8k + 4` and `bytes[0]` holds a dummy high nibble.
    /// * `simple_type` - Target calendar type (`Date`, `Time`, or `DateTime`) for error messages.
    /// * `out` - Caller-supplied 64-byte stack buffer receiving ASCII digit bytes.
    ///
    /// # Returns
    ///
    /// Number of ASCII digit bytes written into `out[..pos]`.
    ///
    /// # Examples
    ///
    /// ```text
    /// bytes = [0x20, 0x26, 0x04, 0x15], odd_nibbles = false -> out[..8] = b"20260415"
    /// bytes = [0x02, 0x02, 0x60, 0x41], odd_nibbles = true  -> out[..7] = b"2026041"
    /// ```
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` if `bytes` is empty or any nibble exceeds `9`.
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175)
    pub(crate) fn decode_bcd_calendar_digits_stack(
        bytes: &[u8],
        odd_nibbles: bool,
        simple_type: DfdlSimpleType,
        out: &mut [u8; 64],
    ) -> DFDLResult<usize> {
        // Reject empty BCD byte slice upfront.
        if bytes.is_empty() {
            return Err(DFDLError::parse_static(
                dfdl_core::ParseKind::InvalidPackedNibble,
                "Parse Error: Cannot parse calendar from empty BCD bytes",
            ));
        }
        // Cursor tracking the number of ASCII digit bytes written into `out`.
        let mut pos: usize = 0;
        for (i, &b) in bytes.iter().enumerate() {
            let high = (b >> 4) & 0x0F;
            let low = b & 0x0F;
            // Validate every active nibble against `0..=9`.
            if (!odd_nibbles || i > 0) && high > 9 {
                return Err(DFDLError::parse(
                    dfdl_core::ParseKind::InvalidPackedNibble,
                    &alloc::format!(
                        "Parse Error: Unable to parse {} from packed data: Invalid high nibble",
                        simple_type.xsd_name()
                    ),
                ));
            }
            if low > 9 {
                return Err(DFDLError::parse_static(
                    dfdl_core::ParseKind::InvalidPackedNibble,
                    "Parse Error: Invalid low nibble",
                ));
            }
            // Write ASCII digit bytes directly into the fixed stack buffer (bounds-checked via `get_mut`).
            if !odd_nibbles || i > 0 {
                if let Some(slot) = out.get_mut(pos) {
                    *slot = b'0'.saturating_add(high);
                    pos = pos.saturating_add(1);
                }
            }
            if let Some(slot) = out.get_mut(pos) {
                *slot = b'0'.saturating_add(low);
                pos = pos.saturating_add(1);
            }
        }
        Ok(pos)
    }

    /// Decodes arbitrary-length BCD calendar bytes into an owned ASCII digit `String`.
    ///
    /// Heap-backed fallback to `decode_bcd_calendar_digits_stack` when `bytes.len() > 32`:
    /// extracts every active nibble (`0..=9`) in big-endian order, skipping the synthetic high
    /// nibble of `bytes[0]` when `odd_nibbles` is `true`.
    ///
    /// # Arguments
    ///
    /// * `bytes` - Non-empty BCD calendar bytes.
    /// * `odd_nibbles` - `true` when bit length was `8k + 4` and `bytes[0]` holds a dummy high nibble.
    /// * `simple_type` - Target calendar type (`Date`, `Time`, or `DateTime`) for error messages.
    ///
    /// # Returns
    ///
    /// Owned ASCII digit `String` preserving leading zeros for pattern matching.
    ///
    /// # Examples
    ///
    /// ```text
    /// bytes = [0x20, 0x26, 0x04, 0x15], odd_nibbles = false -> "20260415"
    /// bytes = [0x02, 0x02, 0x60, 0x41], odd_nibbles = true  -> "2026041"
    /// ```
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` if `bytes` is empty or any nibble exceeds `9`.
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175)
    pub(crate) fn decode_bcd_calendar_digits(
        bytes: &[u8],
        odd_nibbles: bool,
        simple_type: DfdlSimpleType,
    ) -> DFDLResult<String> {
        // Reject empty BCD byte slice upfront.
        if bytes.is_empty() {
            return Err(DFDLError::parse_static(
                dfdl_core::ParseKind::InvalidPackedNibble,
                "Parse Error: Cannot parse calendar from empty BCD bytes",
            ));
        }
        let mut digits = String::new();
        for (i, &b) in bytes.iter().enumerate() {
            let high = (b >> 4) & 0x0F;
            let low = b & 0x0F;
            // Validate every active BCD nibble against `0..=9`.
            if (!odd_nibbles || i > 0) && high > 9 {
                return Err(DFDLError::parse(
                    dfdl_core::ParseKind::InvalidPackedNibble,
                    &alloc::format!(
                        "Parse Error: Unable to parse {} from packed data: Invalid high nibble",
                        simple_type.xsd_name()
                    ),
                ));
            }
            if low > 9 {
                return Err(DFDLError::parse_static(
                    dfdl_core::ParseKind::InvalidPackedNibble,
                    "Parse Error: Invalid low nibble",
                ));
            }
            // Push active high and low decimal digit characters to the heap `String`.
            if !odd_nibbles || i > 0 {
                digits.push(core::char::from_digit(u32::from(high), 10).unwrap_or('0'));
            }
            digits.push(core::char::from_digit(u32::from(low), 10).unwrap_or('0'));
        }
        Ok(digits)
    }
}

