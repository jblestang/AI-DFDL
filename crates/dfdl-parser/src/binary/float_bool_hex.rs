//! Standard integer, boolean, float/double, hexBinary, string, and binary decimal parsing.

use super::*;

impl<'a> ParserEngine<'a> {
    /// Parses a fixed-width signed or unsigned standard binary integer (`1..=64` bits).
    ///
    /// Resolves the implicit bit width when `requested_bits_opt` is `None` (`8` for `Byte`/
    /// `UnsignedByte`, `16` for `Short`/`UnsignedShort`, `32` for `Int`/`UnsignedInt`, and
    /// `64` for `Long`/`UnsignedLong`), reads the raw bits via `read_binary_bits`, and delegates
    /// byte-order normalization and two's-complement sign extension to
    /// `decode_binary_standard_int_bits`.
    ///
    /// # Arguments
    ///
    /// * `simple_type` - Fixed-width signed or unsigned XSD integer type.
    /// * `requested_bits_opt` - Explicit/evaluated bit width, or `None` for implicit width.
    /// * `int_byte_order` - Bit-order-adjusted byte order from `effective_int_byte_order_parse`.
    ///
    /// # Returns
    ///
    /// Typed integer `DfdlValue` (`Byte`, `Short`, `Int`, `Long`, or unsigned counterpart).
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` (insufficient bits / EOF) if `BitReader` lacks `bits`.
    ///
    /// # Implicit Bit Widths
    ///
    /// ```text
    /// xs:byte / xs:unsignedByte   ->  8 bits
    /// xs:short / xs:unsignedShort -> 16 bits
    /// xs:int / xs:unsignedInt     -> 32 bits
    /// xs:long / xs:unsignedLong   -> 64 bits
    /// ```
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155)
    /// * [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
    /// * [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
    pub(super) fn parse_binary_standard_int(
        &mut self,
        simple_type: DfdlSimpleType,
        requested_bits_opt: Option<usize>,
        int_byte_order: ByteOrder,
    ) -> DFDLResult<DfdlValue> {
        // Fall back to the XSD type's natural bit width when lengthKind="implicit".
        let default_bits = match simple_type {
            DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt => 32,
            DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong => 64,
            DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => 16,
            _ => 8,
        };
        let bits = requested_bits_opt.unwrap_or(default_bits);
        // Read raw bits from the bitstream, then apply endianness and sign extension.
        let val_u64 = self.read_binary_bits(bits)?;
        // `decode_binary_standard_int_bits` skips byte reversal for 1-byte / <=8-bit fields,
        // applies `order_integer_bytes` for multi-byte fields, and sign-extends signed types.
        Ok(
            dfdl_kernel::shared::binary_scalar::decode_binary_standard_int_bits(
                val_u64,
                simple_type,
                bits,
                int_byte_order,
            ),
        )
    }

    /// Parses a binary `xs:boolean` element (`1..=32` bits, defaulting to `32` when implicit).
    ///
    /// Validates `bits` in `1..=32`, resolves and range-checks `dfdl:binaryBooleanTrueRep`
    /// and `dfdl:binaryBooleanFalseRep` against `bits`, ensures the two representations are
    /// distinct when both are specified, reads `bits` from `BitReader`, and classifies the
    /// resulting unsigned integer value via `decode_binary_boolean_bits`.
    ///
    /// # Arguments
    ///
    /// * `term` - Resolved `SemanticTerm` carrying `BinaryFormatPlan` boolean rep properties.
    /// * `requested_bits_opt` - Explicit/evaluated bit width, or `None` for implicit `32` bits.
    /// * `int_byte_order` - Bit-order-adjusted byte order for multi-byte boolean fields.
    /// * `rt_len_err_kind` - Error kind (`Parse` vs `SchemaDefinition`) for out-of-range `bits`.
    ///
    /// # Returns
    ///
    /// `DfdlValue::Boolean(true)` or `DfdlValue::Boolean(false)`.
    ///
    /// # Errors
    ///
    /// * `DFDLErrorKind::SchemaDefinition` if `true_rep` or `false_rep` does not fit in `bits`,
    ///   if `true_rep == false_rep`, or if a static bit width is outside `1..=32`.
    /// * `DFDLErrorKind::Parse` if a runtime bit width is outside `1..=32`, if both reps are
    ///   specified and the wire value matches neither, or on EOF.
    ///
    /// # Truth Table
    ///
    /// ```text
    /// (true_rep, false_rep) | wire == T | wire == F | other value
    /// ----------------------+-----------+-----------+-------------------------
    /// (Some(T), Some(F))    | true      | false     | Parse Error
    /// (Some(T), None)       | true      | false     | false (if != T)
    /// (None,    Some(F))    | true      | false     | true  (if != F)
    /// (None,    None)       | true != 0 | false ==0 | true (any non-zero bits)
    /// ```
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172)
    pub(super) fn parse_binary_boolean(
        &mut self,
        term: &SemanticTerm,
        requested_bits_opt: Option<usize>,
        int_byte_order: ByteOrder,
        rt_len_err_kind: DFDLErrorKind,
    ) -> DFDLResult<DfdlValue> {
        // DFDL 1.0 §13.10 specifies an implicit length of 32 bits (4 bytes) for binary booleans.
        let bits = requested_bits_opt.unwrap_or(32);
        // Enforce valid binary boolean bit width (`1..=32` bits).
        if bits == 0 || bits > 32 {
            return Err(DFDLError::from_class(
                dfdl_core::ErrorClass::Parse(dfdl_core::ParseKind::ValueOutOfRange)
                    .project_to_kind(rt_len_err_kind),
                &alloc::format!(
                    "Parse Error: binary xs:boolean length in bits must be 1..=32, got {}",
                    bits
                ),
            ));
        }
        // Validate optional `binaryBooleanTrueRep` and `binaryBooleanFalseRep` against `bits`.
        let bin_fmt = term.binary_format(self.core.schema);
        // Fall back to `BinaryFormatPlan::default()` when no binary format plan is attached.
        let default_true = BinaryFormatPlan::default().binary_boolean_true_rep;
        let default_false = BinaryFormatPlan::default().binary_boolean_false_rep;
        // Validate `binaryBooleanTrueRep` fits within `bits` unsigned integer range.
        let true_rep = dfdl_kernel::shared::binary_scalar::validate_binary_boolean_rep(
            bin_fmt.map_or(default_true, |b| b.binary_boolean_true_rep),
            bits,
        )?;
        // Validate `binaryBooleanFalseRep` fits within `bits` unsigned integer range.
        let false_rep = dfdl_kernel::shared::binary_scalar::validate_binary_boolean_rep(
            bin_fmt.map_or(default_false, |b| b.binary_boolean_false_rep),
            bits,
        )?;
        // Reject ambiguous schemas where both boolean wire representations map to the same integer.
        if let (Some(t), Some(f)) = (true_rep, false_rep) {
            if t == f {
                return Err(DFDLError::sde_static(dfdl_core::SdeKind::General,
                    "Schema Definition Error: dfdl:binaryBooleanTrueRep and dfdl:binaryBooleanFalseRep must not be equal",
                ));
            }
        }
        // Read raw bits and compare against true/false representations in effective byte order.
        let raw_u64 = self.read_binary_bits(bits)?;
        // Compare normalized integer against `(true_rep, false_rep)` or non-zero fallback.
        let is_true = dfdl_kernel::shared::binary_scalar::decode_binary_boolean_bits(
            raw_u64,
            bits,
            int_byte_order,
            true_rep,
            false_rep,
        )?;
        Ok(DfdlValue::Boolean(is_true))
    }

    /// Parses a binary `xs:float` (`32` bits) or `xs:double` (`64` bits).
    ///
    /// Enforces exact 32-bit (`xs:float`) or 64-bit (`xs:double`) length, swaps wire bytes
    /// according to `int_byte_order`, and decodes either IEEE-754 bits (`f32::from_bits` /
    /// `f64::from_bits`) or IBM System/390 hexadecimal floating-point (`decode_ibm390_f32` /
    /// `decode_ibm390_f64`) per `dfdl:binaryFloatRep`.
    ///
    /// # Arguments
    ///
    /// * `simple_type` - `DfdlSimpleType::Float` or `DfdlSimpleType::Double`.
    /// * `term` - Resolved `SemanticTerm` used to resolve `dfdl:binaryFloatRep`.
    /// * `requested_bits_opt` - Explicit/evaluated bit width, or `None` for implicit `32`/`64`.
    /// * `int_byte_order` - Bit-order-adjusted byte order for 4-byte or 8-byte swapping.
    /// * `runtime_or_prefixed_len` - `true` when bit width comes from runtime/prefixed framing.
    ///
    /// # Returns
    ///
    /// `DfdlValue::Float` or `DfdlValue::Double`.
    ///
    /// # Errors
    ///
    /// * `DFDLErrorKind::SchemaDefinition` if a static bit width is not `32` (float) or `64` (double).
    /// * `DFDLErrorKind::Parse` if a runtime bit width is invalid, IBM 390 float decoding fails,
    ///   or `BitReader` hits EOF.
    ///
    /// # Supported Representations
    ///
    /// ```text
    /// BinaryFloatRep::Ieee      -> 32-bit IEEE-754 binary32 / 64-bit IEEE-754 binary64
    /// BinaryFloatRep::Ibm390Hex -> 32-bit / 64-bit IBM System/390 base-16 exponent float
    /// ```
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170)
    pub(super) fn parse_binary_float_or_double(
        &mut self,
        simple_type: DfdlSimpleType,
        term: &SemanticTerm,
        requested_bits_opt: Option<usize>,
        int_byte_order: ByteOrder,
        runtime_or_prefixed_len: bool,
    ) -> DFDLResult<DfdlValue> {
        // Select Parse vs SchemaDefinition error kind for bit-width mismatches.
        let rt_len_err_kind = if runtime_or_prefixed_len {
            DFDLErrorKind::Parse
        } else {
            DFDLErrorKind::SchemaDefinition
        };
        if simple_type == DfdlSimpleType::Float {
            // `xs:float` requires an exact 32-bit representation.
            let bits = requested_bits_opt.unwrap_or(32);
            if bits != 32 {
                let msg = alloc::format!(
                    "{}: binary xs:float must be 32 bits, got {} bits",
                    if runtime_or_prefixed_len {
                        "Parse Error"
                    } else {
                        "Schema Definition Error"
                    },
                    bits
                );
                return Err(DFDLError::from_class(
                    dfdl_core::ErrorClass::default_for(rt_len_err_kind),
                    &msg,
                ));
            }
            // Read 32 raw bits and normalize byte order before float bit reinterpretation.
            let val_u32 = self.read_binary_bits(bits)? as u32;
            let ordered = dfdl_kernel::shared::binary_scalar::reorder_float32_bits_parse(
                val_u32,
                int_byte_order,
            );
            // Dispatch between IBM 390 hex float and IEEE-754 single precision.
            let f = match self.eff_binary_float_rep_sir(term) {
                BinaryFloatRep::Ibm390Hex => dfdl_core::util::decode_ibm390_f32(ordered)?,
                BinaryFloatRep::Ieee => f32::from_bits(ordered),
            };
            Ok(DfdlValue::Float(f))
        } else {
            // `xs:double` requires an exact 64-bit representation.
            let bits = requested_bits_opt.unwrap_or(64);
            if bits != 64 {
                let msg = alloc::format!(
                    "{}: binary xs:double must be 64 bits, got {} bits",
                    if runtime_or_prefixed_len {
                        "Parse Error"
                    } else {
                        "Schema Definition Error"
                    },
                    bits
                );
                return Err(DFDLError::from_class(
                    dfdl_core::ErrorClass::default_for(rt_len_err_kind),
                    &msg,
                ));
            }
            // Read 64 raw bits and normalize byte order before double bit reinterpretation.
            let val_u64 = self.read_binary_bits(bits)?;
            let ordered = dfdl_kernel::shared::binary_scalar::reorder_float64_bits_parse(
                val_u64,
                int_byte_order,
            );
            // Dispatch between IBM 390 hex double and IEEE-754 double precision.
            let d = match self.eff_binary_float_rep_sir(term) {
                BinaryFloatRep::Ibm390Hex => dfdl_core::util::decode_ibm390_f64(ordered),
                BinaryFloatRep::Ieee => f64::from_bits(ordered),
            };
            Ok(DfdlValue::Double(d))
        }
    }

    /// Parses an opaque `xs:hexBinary` element into raw bytes (`DfdlValue::HexBinary`).
    ///
    /// Handles all valid DFDL framing modes for `xs:hexBinary`:
    /// - `lengthKind="implicit"`: uses `xs:maxLength` or `xs:length` facet in bytes.
    /// - `eff_units == LengthUnits::Bits`: reads explicit/dynamic bit counts or until
    ///   `endOfParent`/delimiter; when a trailing chunk has `< 8` bits under
    ///   `BitOrder::MostSignificantBitFirst`, left-aligns the partial bits in the final octet.
    /// - `lengthKind="endOfParent"` with `lengthUnits="characters"`: ignores character units per
    ///   DFDL 1.0 and reads whole octets until EOF.
    /// - Explicit byte length or delimited scan: checks `max_hex_binary_length_in_bytes` tunable
    ///   both before and after reading to bound memory allocation.
    ///
    /// # Arguments
    ///
    /// * `term` - Resolved `SemanticTerm` with framing, facets, and bit-order metadata.
    /// * `dynamic_len` - Evaluated length in `eff_units`, or `None` for implicit/delimited/`endOfParent`.
    /// * `eff_units` - Effective length units (`Bits` for `endOfParent`, else `term.framing.length_units`).
    ///
    /// # Returns
    ///
    /// `DfdlValue::HexBinary(Vec<u8>)` containing the extracted octets.
    ///
    /// # Errors
    ///
    /// * `DFDLErrorKind::SchemaDefinition` if `lengthKind="implicit"` lacks `xs:length`/`xs:maxLength`.
    /// * `DFDLErrorKind::Parse` if byte length exceeds `max_hex_binary_length_in_bytes` or EOF occurs
    ///   before reading the requested bits/bytes.
    ///
    /// # Partial Byte Alignment (`LengthUnits::Bits`)
    ///
    /// ```text
    /// 12 bits under MostSignificantBitFirst:
    ///   chunk 1 (8 bits): 0xAB -> 0xAB
    ///   chunk 2 (4 bits): 0x0C -> 0xC0 (shifted left by 8 - 4 = 4 bits)
    /// 12 bits under LeastSignificantBitFirst:
    ///   chunk 1 (8 bits): 0xAB -> 0xAB
    ///   chunk 2 (4 bits): 0x0C -> 0x0C (unshifted low bits)
    /// ```
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147)
    /// * [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155)
    /// * [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178)
    pub(super) fn parse_binary_hex_binary(
        &mut self,
        term: &SemanticTerm,
        dynamic_len: Option<usize>,
        eff_units: LengthUnits,
    ) -> DFDLResult<DfdlValue> {
        // `xs:hexBinary` with `lengthKind="implicit"` derives its byte length from XSD facets.
        let imp_byte_len = if term.framing.length_kind == LengthKind::Implicit {
            let Some(l) = term.facets().and_then(|f| f.max_length.or(f.length)) else {
                return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidFacetRestriction,
                    "Schema Definition Error: xs:hexBinary with lengthKind='implicit' requires xs:length or xs:maxLength facet",
                ));
            };
            Some(l)
        } else {
            None
        };
        // Pre-check against `maxHexBinaryLengthInBytes` tunable when length is known upfront.
        if let Some(max_len) = self.core.schema.max_hex_binary_length_in_bytes() {
            // Round bit-measured lengths up to whole octets via `div_ceil(8)`.
            let expected_bytes = if let Some(l) = imp_byte_len {
                Some(l)
            } else if eff_units == LengthUnits::Bits {
                dynamic_len.map(|l| l.div_ceil(8))
            } else {
                dynamic_len
            };
            if let Some(exp_len) = expected_bytes {
                if exp_len > max_len {
                    return Err(DFDLError::parse(dfdl_core::ParseKind::ValueOutOfRange,
                        &alloc::format!(
                            "Parse Error: xs:hexBinary length ({}) exceeds maximum allowed length of {} bytes",
                            exp_len, max_len
                        ),
                    ));
                }
            }
        }
        let mut bytes = Vec::new();
        if let Some(imp_len) = imp_byte_len {
            // Implicit facet length: verify sufficient bits before reading `imp_len` bytes.
            let need_bits = imp_len.saturating_mul(8);
            if !self.reader.has_bits(need_bits) {
                return Err(self.reader.insufficient_bits_err(need_bits));
            }
            // Read each octet sequentially into the byte vector.
            for _ in 0..imp_len {
                let b = self.read_binary_bits(8)? as u8;
                try_push(&mut bytes, b)?;
            }
        } else if eff_units == LengthUnits::Bits {
            if let Some(mut bits_left) = dynamic_len {
                // Bit-measured hexBinary: verify total bit count before reading.
                if !self.reader.has_bits(bits_left) {
                    return Err(self.reader.insufficient_bits_err(bits_left));
                }
                // Consume up to 8 bits per iteration until `bits_left` reaches zero.
                while bits_left > 0 {
                    let chunk = bits_left.min(8);
                    let val = self.read_binary_bits(chunk)? as u8;
                    // Compute left shift needed if trailing chunk is sub-byte (< 8 bits).
                    let shift = 8usize.saturating_sub(chunk);
                    // Under MSB-first bit order, trailing `< 8` bits occupy the high bits of the last octet.
                    let byte_val = if chunk < 8
                        && term.framing.bit_order == BitOrder::MostSignificantBitFirst
                    {
                        val.checked_shl(shift as u32).unwrap_or(0)
                    } else {
                        val
                    };
                    try_push(&mut bytes, byte_val)?;
                    bits_left = bits_left.saturating_sub(chunk);
                }
            } else if term.framing.length_kind == LengthKind::EndOfParent {
                // Read remaining bits in `endOfParent` scope up to 8 bits at a time until EOF.
                while !self.reader.is_at_eof() {
                    let avail = self.reader.available_bits();
                    // Stop cleanly if bit cursor reached EOF between checks.
                    let chunk = avail.min(8);
                    if chunk == 0 {
                        break;
                    }
                    let val = self.read_binary_bits(chunk)? as u8;
                    // Left-align partial final chunk under MSB-first bit ordering.
                    let byte_val = if chunk < 8
                        && term.framing.bit_order == BitOrder::MostSignificantBitFirst
                    {
                        val.checked_shl(8u32.saturating_sub(chunk as u32))
                            .unwrap_or(0)
                    } else {
                        val
                    };
                    try_push(&mut bytes, byte_val)?;
                }
            } else {
                // Delimited bit-unit fallback: read whole octets until an in-scope delimiter or EOF.
                while !self.reader.is_at_eof() && !self.peek_any_in_scope_delimiter() {
                    let b = self.read_binary_bits(8)? as u8;
                    try_push(&mut bytes, b)?;
                }
            }
        } else if term.framing.length_kind == LengthKind::EndOfParent
            && term.framing.length_units == LengthUnits::Characters
        {
            // DFDL §12.3.8: lengthUnits="characters" is ignored for hexBinary endOfParent.
            while !self.reader.is_at_eof() {
                let b = self.read_binary_bits(8)? as u8;
                try_push(&mut bytes, b)?;
            }
        } else if let Some(len) = dynamic_len {
            // Byte-measured explicit/prefixed length: verify bits and read `len` octets.
            let need_bits = len.saturating_mul(8);
            if !self.reader.has_bits(need_bits) {
                return Err(self.reader.insufficient_bits_err(need_bits));
            }
            // Read each byte via 8-bit reads to respect active bit order.
            for _ in 0..len {
                let b = self.read_binary_bits(8)? as u8;
                try_push(&mut bytes, b)?;
            }
        } else if term.framing.length_kind == LengthKind::EndOfParent {
            // Byte-measured `endOfParent`: consume octets to parent boundary EOF.
            while !self.reader.is_at_eof() {
                let b = self.read_binary_bits(8)? as u8;
                try_push(&mut bytes, b)?;
            }
        } else {
            // Byte-measured delimited/pattern scan: consume octets until delimiter or EOF.
            while !self.reader.is_eof() && !self.peek_any_in_scope_delimiter() {
                let b = self.read_binary_bits(8)? as u8;
                try_push(&mut bytes, b)?;
            }
        }
        // Post-check against `maxHexBinaryLengthInBytes` for delimited/`endOfParent` lengths.
        if let Some(max_len) = self.core.schema.max_hex_binary_length_in_bytes() {
            // Guard against unbounded memory growth on delimited/endOfParent payloads.
            if bytes.len() > max_len {
                return Err(DFDLError::parse(dfdl_core::ParseKind::ValueOutOfRange,
                    &alloc::format!(
                        "Parse Error: xs:hexBinary length ({}) exceeds maximum allowed length of {} bytes",
                        bytes.len(), max_len
                    ),
                ));
            }
        }
        Ok(DfdlValue::HexBinary(bytes))
    }

    /// Parses a string or fallback text-encoded element occurring inside a binary dispatch path.
    ///
    /// Supports both fixed sub-byte character encodings (such as 5-bit/6-bit/7-bit packed
    /// encodings where `char_bits` is `Some(n)`) and byte-oriented encodings (including
    /// character-counted UTF-8 sequences via lead-byte continuation lengths, bit-length slices,
    /// and byte-length payloads decoded through `decode_text_bytes`).
    ///
    /// # Arguments
    ///
    /// * `term` - Resolved `SemanticTerm` carrying encoding, `length_units`, and `bit_order`.
    /// * `dynamic_len` - Explicit/evaluated length in `term.framing.length_units`, or `None`.
    ///
    /// # Returns
    ///
    /// `DfdlValue::String` containing the decoded character sequence.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::Parse` on insufficient bits/EOF or invalid character encoding
    /// sequences reported by `decode_text_bytes`.
    ///
    /// # UTF-8 Lead-Byte Lengths (`lengthUnits="characters"`)
    ///
    /// ```text
    /// 0x00..=0x7F -> 1 byte total (0 continuation bytes)
    /// 0xC0..=0xDF -> 2 bytes total (1 continuation byte)
    /// 0xE0..=0xEF -> 3 bytes total (2 continuation bytes)
    /// 0xF0..=0xF7 -> 4 bytes total (3 continuation bytes)
    /// ```
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147)
    /// * [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160)
    pub(super) fn parse_binary_string(
        &mut self,
        term: &SemanticTerm,
        dynamic_len: Option<usize>,
    ) -> DFDLResult<DfdlValue> {
        let explicit_len = dynamic_len.unwrap_or(0);
        // Check for fixed sub-byte character width (e.g. 5/6/7-bit encodings).
        let eff_char_bits = self.eff_encoding_char_bits_sir(term);
        let eff_enc = self.eff_encoding_sir(term);
        let utf16_var = term.framing.utf16_width == dfdl_sir::common::Utf16Width::Variable;
        let is_utf8_enc = eff_enc == dfdl_core::encoding::EncodingKind::Utf8;
        let default_char_bits = eff_enc.char_bits();
        // Sub-byte encoding fast path: decode `char_bits` at a time into Unicode scalars.
        if let Some(char_bits) = eff_char_bits.or(default_char_bits) {
            let mut s = String::new();
            let err_policy = term.framing.encoding_error_policy_error;
            let mut push_sub_byte = |val: u64| -> DFDLResult<()> {
                if err_policy {
                    let Some(ch) = dfdl_core::encoding::decode_sub_byte_char_strict(val, eff_enc)
                    else {
                        return Err(DFDLError::parse(dfdl_core::ParseKind::EncodingError,
                            &alloc::format!(
                                "Parse Error: Unmapped sub-byte code {val} for encoding {eff_enc} with encodingErrorPolicy='error'"
                            ),
                        ));
                    };
                    s.push(ch);
                } else {
                    s.push(dfdl_core::encoding::decode_sub_byte_char(val, eff_enc));
                }
                Ok(())
            };
            if let Some(l) = dynamic_len {
                // Convert bit count into character count when `lengthUnits="bits"`.
                let num_chars = match term.framing.length_units {
                    LengthUnits::Bits => l.checked_div(char_bits).unwrap_or(0),
                    _ => l,
                };
                // Read and decode `num_chars` fixed-bit characters sequentially.
                for _ in 0..num_chars {
                    let val = self.read_binary_bits(char_bits)?;
                    push_sub_byte(val)?;
                }
            } else {
                // Without explicit length, consume `char_bits`-wide characters until EOF.
                while !self.reader.is_at_eof() {
                    if let Ok(val) = self.read_binary_bits(char_bits) {
                        push_sub_byte(val)?;
                    } else {
                        break;
                    }
                }
            }
            return Ok(DfdlValue::String(s));
        }
        // Byte-oriented encoding path: collect raw bytes according to `length_units`.
        let mut bytes = Vec::new();
        if term.framing.length_units == LengthUnits::Characters && is_utf8_enc {
            // Read exact UTF-8 character count by inspecting each lead byte's sequence length.
            for _ in 0..explicit_len {
                let lead = self.read_binary_bits(8)? as u8;
                try_push(&mut bytes, lead)?;
                let extra = dfdl_core::encoding::utf8_sequence_len(lead).saturating_sub(1);
                // Consume only valid continuation bytes, rolling back on truncated/invalid sequences.
                for pos in 0..extra {
                    if !self.reader.has_bits(8) {
                        break;
                    }
                    let cp_cont = self.reader.checkpoint();
                    let b = self.read_binary_bits(8)? as u8;
                    if !dfdl_core::encoding::utf8_is_valid_continuation(lead, pos, b) {
                        let _ = self.reader.rollback(cp_cont);
                        break;
                    }
                    try_push(&mut bytes, b)?;
                }
            }
        } else if term.framing.length_units == LengthUnits::Characters
            && matches!(
                eff_enc,
                dfdl_core::encoding::EncodingKind::Utf16Be
                    | dfdl_core::encoding::EncodingKind::Utf16Le
            )
        {
            // Fixed UTF-16 counts 16-bit code units; variable UTF-16 counts Unicode scalars (`AUD-06`).
            let is_be = eff_enc == dfdl_core::encoding::EncodingKind::Utf16Be;
            if !utf16_var {
                for _ in 0..explicit_len.saturating_mul(2) {
                    let b = self.read_binary_bits(8)? as u8;
                    try_push(&mut bytes, b)?;
                }
            } else {
                for _ in 0..explicit_len {
                    let b0 = self.read_binary_bits(8)? as u8;
                    let b1 = self.read_binary_bits(8)? as u8;
                    try_push(&mut bytes, b0)?;
                    try_push(&mut bytes, b1)?;
                    let unit = if is_be {
                        u16::from_be_bytes([b0, b1])
                    } else {
                        u16::from_le_bytes([b0, b1])
                    };
                    // High surrogate pairs with an immediately following low surrogate code unit.
                    if (0xD800..=0xDBFF).contains(&unit) {
                        let b2 = self.read_binary_bits(8)? as u8;
                        let b3 = self.read_binary_bits(8)? as u8;
                        try_push(&mut bytes, b2)?;
                        try_push(&mut bytes, b3)?;
                    }
                }
            }
        } else if term.framing.length_units == LengthUnits::Characters
            && matches!(
                eff_enc,
                dfdl_core::encoding::EncodingKind::Ucs2Be
                    | dfdl_core::encoding::EncodingKind::Ucs2Le
            )
        {
            // UCS-2 is strictly 2 bytes per character (`AUD-06`).
            for _ in 0..explicit_len.saturating_mul(2) {
                let b = self.read_binary_bits(8)? as u8;
                try_push(&mut bytes, b)?;
            }
        } else if term.framing.length_units == LengthUnits::Characters
            && matches!(
                eff_enc,
                dfdl_core::encoding::EncodingKind::Utf32Be
                    | dfdl_core::encoding::EncodingKind::Utf32Le
            )
        {
            // UTF-32 is strictly 4 bytes per character (`AUD-06`).
            for _ in 0..explicit_len.saturating_mul(4) {
                let b = self.read_binary_bits(8)? as u8;
                try_push(&mut bytes, b)?;
            }
        } else if term.framing.length_units == LengthUnits::Bits {
            // Bit-measured string: pack 8-bit octets and MSB-align any trailing partial byte.
            let mut bits_left = explicit_len;
            while bits_left > 0 {
                // Read up to 8 bits per iteration.
                let chunk = bits_left.min(8);
                let val = self.read_binary_bits(chunk)? as u8;
                let shift = 8usize.saturating_sub(chunk);
                // Shift sub-byte remainder into high bits under MSB-first bit ordering.
                let byte_val =
                    if chunk < 8 && term.framing.bit_order == BitOrder::MostSignificantBitFirst {
                        val.checked_shl(shift as u32).unwrap_or(0)
                    } else {
                        val
                    };
                try_push(&mut bytes, byte_val)?;
                bits_left = bits_left.saturating_sub(chunk);
            }
        } else {
            // Byte or single-byte character count: read `explicit_len` octets directly.
            for _ in 0..explicit_len {
                let b = self.read_binary_bits(8)? as u8;
                try_push(&mut bytes, b)?;
            }
        }
        // Enforce `encodingErrorPolicy="error"` consistently with text parsing (`AUD-06`).
        if term.framing.encoding_error_policy_error
            && dfdl_core::encoding::has_malformed_input_with_utf16_width(&bytes, eff_enc, utf16_var)
        {
            return Err(DFDLError::parse(dfdl_core::ParseKind::EncodingError,
                &alloc::format!(
                    "Parse Error: Malformed input for encoding {eff_enc} with encodingErrorPolicy='error'"
                ),
            ));
        }
        // Decode accumulated octets honoring `utf16Width`.
        let s =
            dfdl_core::encoding::decode_text_bytes_with_utf16_width(&bytes, eff_enc, utf16_var)?;
        Ok(DfdlValue::String(s))
    }

    /// Parses an arbitrary-width `xs:decimal`, `xs:integer`, or `xs:nonNegativeInteger` in
    /// standard twos-complement/unsigned binary representation (`binaryNumberRep="binary"`).
    ///
    /// Rejects `lengthKind="implicit"` (arbitrary-precision decimals/integers lack an intrinsic
    /// byte width). For `bits <= 64`, reads a single `u64`, normalizes endianness via
    /// `order_integer_bytes`, optionally sign-extends via `sign_extend`, and applies
    /// `effective_virtual_point`. For `bits > 64`, reads big- or little-endian octets (handling
    /// non-byte-multiple `leading_bits`), tests the sign bit when `eff_signed` is `true`, takes
    /// the two's-complement negation in-place for negative values, converts the unsigned
    /// big-endian magnitude via `bytes_to_decimal_string`, and formats the virtual decimal point.
    ///
    /// # Arguments
    ///
    /// * `simple_type` - `Decimal`, `Integer`, or `NonNegativeInteger`.
    /// * `term` - Resolved `SemanticTerm` carrying `decimal_signed` and `binary_decimal_virtual_point`.
    /// * `dynamic_len` - Explicit/evaluated length in `term.framing.length_units`, or `None`.
    /// * `requested_bits_opt` - Requested length in bits (`None` falls back to `32` if non-implicit).
    /// * `byte_orders` - Pair `(eff_byte_order, int_byte_order)` for multi-byte (`> 64`-bit) vs
    ///   word-sized (`<= 64`-bit) byte ordering.
    ///
    /// # Returns
    ///
    /// `DfdlValue::Decimal` containing the canonical decimal/integer string.
    ///
    /// # Errors
    ///
    /// * `DFDLErrorKind::SchemaDefinition` when `lengthKind="implicit"` and `dynamic_len` is `None`.
    /// * `DFDLErrorKind::Parse` when `xs:nonNegativeInteger` receives a negative value, when
    ///   `xs:integer`/`xs:nonNegativeInteger` has a non-zero fraction after virtual point scaling,
    ///   or when `BitReader` encounters EOF.
    ///
    /// # Normative References
    ///
    /// * [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
    /// * [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
    ///
    /// # Wide (`> 64`-Bit) Two's-Complement Assembly
    ///
    /// ```text
    /// bits = 8 * full_bytes + (leading_bits if < 8)
    ///   BigEndian:    [leading_bits (MSB)] -> [full_bytes...]
    ///   LittleEndian: [full_bytes (LSB first)...] -> [leading_bits] -> reverse()
    ///   Sign bit:     byte[0] & (1 << (leading_bits - 1))  (or 0x80 when byte-aligned)
    ///   If negative:  invert masked bits -> add 1 with carry from LSB -> bytes_to_decimal_string
    /// ```
    ///
    /// # Examples
    ///
    /// ```text
    /// 64-bit signed, virtual_point = 2, raw = -12345  -> "-123.45"
    /// 128-bit unsigned BE [0x01, 0x00, ..., 0x00]     -> "170141183460469231731687303715884105728"
    /// 128-bit signed BE   [0xFF, 0xFF, ..., 0xFF]     -> "-1"
    /// ```
    pub(super) fn parse_binary_decimal_or_integer(
        &mut self,
        simple_type: DfdlSimpleType,
        term: &SemanticTerm,
        dynamic_len: Option<usize>,
        requested_bits_opt: Option<usize>,
        byte_orders: (ByteOrder, ByteOrder),
    ) -> DFDLResult<DfdlValue> {
        let (eff_byte_order, int_byte_order) = byte_orders;
        // `xs:decimal`, `xs:integer`, and `xs:nonNegativeInteger` require an explicit or prefixed length.
        if term.framing.length_kind == LengthKind::Implicit && dynamic_len.is_none() {
            return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                &alloc::format!(
                    "Schema Definition Error: lengthKind=\"implicit\" is not supported for binary {}",
                    simple_type.xsd_name()
                ),
            ));
        }
        // Resolve signedness and virtual decimal point from `BinaryFormatPlan`.
        let bin_fmt = term.binary_format(self.core.schema);
        let decimal_signed = bin_fmt.is_none_or(|b| b.decimal_signed);
        let virtual_point = bin_fmt.map_or(0, |b| b.binary_decimal_virtual_point);
        // Only `xs:decimal` honors `dfdl:decimalSigned` and `dfdl:binaryDecimalVirtualPoint`.
        let eff_signed = dfdl_core::util::effective_binary_signed(simple_type, decimal_signed);
        let eff_vp = dfdl_core::util::effective_virtual_point(simple_type, virtual_point);
        // Fall back to 32 bits if `dynamic_len` was omitted on a non-implicit path.
        let bits = requested_bits_opt.unwrap_or(32);
        let raw_dec = if bits <= 64 {
            // Fast path (`<= 64` bits): decode in a single `u64` register.
            let val_u64 = self.read_binary_bits(bits)?;
            // Reorder multi-byte words according to bit-order-adjusted `int_byte_order`.
            let ordered = dfdl_core::util::order_integer_bytes(val_u64, bits, int_byte_order);
            // Sign-extend only when the effective schema/XSD type is signed.
            let val_str = if eff_signed {
                alloc::format!("{}", sign_extend(ordered, bits))
            } else {
                alloc::format!("{}", ordered)
            };
            // Skip virtual-point formatting when `eff_vp == 0` to avoid extra allocation.
            if eff_vp == 0 {
                val_str
            } else {
                Self::format_virtual_decimal_str(&val_str, eff_vp)?
            }
        } else {
            // Wide path (`> 64` bits): assemble big-endian magnitude bytes in `raw_bytes`.
            // Guard against wire-driven multi-GiB preallocation before reading (`AUD-F04`).
            if !self.reader.has_bits(bits) {
                if self.reader.is_limit_exceeded() {
                    return Err(DFDLError::limit_static(
                        dfdl_core::LimitKind::OutOfMemory,
                        "Implementation Limit: Streaming byte source buffer limit exceeded",
                    ));
                }
                return Err(DFDLError::parse(dfdl_core::ParseKind::InsufficientData,
                    &alloc::format!(
                        "Parse Error: Insufficient bits for binary numeric scalar (needed {}, available {})",
                        bits,
                        self.reader.available_bits()
                    ),
                )
                .with_shortage_bits(bits));
            }
            let total_bytes = (bits.saturating_add(7)).checked_div(8).unwrap_or(0);
            let rem8 = bits.checked_rem(8).unwrap_or(0);
            // Number of significant bits in the most-significant byte (`1..=8`).
            let leading_bits = if rem8 == 0 { 8 } else { rem8 };
            let remaining_bits = if leading_bits < 8 {
                bits.saturating_sub(leading_bits)
            } else {
                bits
            };
            let full_bytes = remaining_bits.checked_div(8).unwrap_or(0);
            let mut raw_bytes = Vec::with_capacity(total_bytes.min(1024));
            if eff_byte_order == ByteOrder::LittleEndian {
                // Little-endian wire order: read least-significant full bytes first, then any
                // high-order partial bits, and reverse to obtain big-endian byte order.
                for _ in 0..full_bytes {
                    let b = self.read_binary_bits(8)? as u8;
                    try_push(&mut raw_bytes, b)?;
                }
                // Consume trailing high-order sub-byte remainder if bit count is not a multiple of 8.
                if leading_bits < 8 {
                    let b = self.read_binary_bits(leading_bits)? as u8;
                    try_push(&mut raw_bytes, b)?;
                }
                // Reverse to canonical big-endian order for `bytes_to_decimal_string`.
                raw_bytes.reverse();
            } else {
                // Big-endian wire order: read most-significant partial byte first, then full bytes.
                if leading_bits < 8 {
                    let b = self.read_binary_bits(leading_bits)? as u8;
                    try_push(&mut raw_bytes, b)?;
                }
                // Consume remaining full octets in most-significant-first order.
                for _ in 0..full_bytes {
                    let b = self.read_binary_bits(8)? as u8;
                    try_push(&mut raw_bytes, b)?;
                }
            }

            // Inspect the most-significant bit of the top byte to detect two's-complement sign.
            let first_byte = raw_bytes.first().copied().unwrap_or(0);
            let is_neg = if eff_signed {
                if leading_bits < 8 {
                    // Partial leading byte: sign bit is at bit index `leading_bits - 1`.
                    (first_byte & (1 << (leading_bits.saturating_sub(1)))) != 0
                } else {
                    // Full leading byte: sign bit is standard MSB `0x80`.
                    (first_byte & 0x80) != 0
                }
            } else {
                // Unsigned numbers (`decimalSigned="no"` or `xs:nonNegativeInteger`) are never negative.
                false
            };

            // Two's-complement negation (`!x + 1`) masked to `leading_bits` in byte 0.
            if is_neg {
                for (i, b) in raw_bytes.iter_mut().enumerate() {
                    if i == 0 && leading_bits < 8 {
                        // Mask off unused upper bits of the partial MSB byte after bitwise inversion.
                        let mask =
                            (1u8.checked_shl(leading_bits as u32).unwrap_or(0)).saturating_sub(1);
                        *b = (!*b) & mask;
                    } else {
                        *b = !*b;
                    }
                }
                // Propagate `+1` carry from least-significant byte to most-significant byte.
                let mut carry = 1u16;
                for b in raw_bytes.iter_mut().rev() {
                    let sum = (*b as u16).saturating_add(carry);
                    *b = sum as u8;
                    carry = sum >> 8;
                }
            }

            // Convert unsigned big-endian magnitude into base-10 string and re-apply sign + virtual point.
            let dec_str = Self::bytes_to_decimal_string(&raw_bytes)?;
            let val_str = if is_neg {
                alloc::format!("-{}", dec_str)
            } else {
                dec_str
            };
            Self::format_virtual_decimal_str(&val_str, eff_vp)?
        };
        // Reject negative values targeting `xs:nonNegativeInteger`.
        if simple_type == DfdlSimpleType::NonNegativeInteger && raw_dec.starts_with('-') {
            return Err(DFDLError::parse(dfdl_core::ParseKind::ValueOutOfRange,
                &alloc::format!(
                    "Parse Error: Value {} is negative, out of range for type xs:nonNegativeInteger",
                    raw_dec
                ),
            ));
        }
        // Strip `.0+` for integral XSD types and reject non-zero fractional values.
        if matches!(
            simple_type,
            DfdlSimpleType::Integer | DfdlSimpleType::NonNegativeInteger
        ) {
            if let Some((int_part, frac_part)) = raw_dec.split_once('.') {
                // Non-zero fractional digits violate integer type constraints.
                if !frac_part.chars().all(|c| c == '0') {
                    return Err(DFDLError::parse(
                        dfdl_core::ParseKind::ConversionFailed,
                        &alloc::format!(
                            "Parse Error: Value {} is not a valid {}",
                            raw_dec,
                            simple_type.xsd_name()
                        ),
                    ));
                }
                // Return integer prefix only without `.0...`.
                return Ok(DfdlValue::Decimal(alloc::string::ToString::to_string(
                    int_part,
                )));
            }
        }
        Ok(DfdlValue::Decimal(raw_dec))
    }
}
