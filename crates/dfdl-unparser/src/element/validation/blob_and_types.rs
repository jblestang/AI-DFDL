//! Blob URI, `xs:hexBinary`, boolean, calendar, decimal, and binary bit-bound validators.

use super::*;

/// Maximum byte length accepted for Daffodil `file:` blob URI strings (`R2-M03`).
#[cfg(feature = "std")]
pub(crate) const MAX_BLOB_URI_BYTES: usize = 4096;

/// Default upper bound in bytes when reading a `file:` blob payload into memory (`R2-H01`).
#[cfg(feature = "std")]
pub(crate) const DEFAULT_MAX_BLOB_READ_BYTES: usize = 64 * 1024 * 1024;

/// Error returned by [`read_file_blob_bytes`] when opening or streaming a `file:` blob fails.
#[cfg(feature = "std")]
pub(crate) enum BlobReadError {
    /// URI exceeded [`MAX_BLOB_URI_BYTES`], failed to decode, or the file could not be opened.
    OpenFailed,
    /// File contents exceeded the caller-supplied byte cap (`usize` holds the observed length).
    TooLarge(usize),
    /// Fallible buffer reservation failed while reading the blob payload.
    OutOfMemory,
}

/// Returns `true` when `clean` begins with a case-insensitive `file:` URI scheme.
#[inline]
pub(crate) fn is_file_blob_uri(clean: &str) -> bool {
    clean
        .split_once(':')
        .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("file"))
}

/// Decodes a `file:` blob URI into a local filesystem path with bounded allocation (`R2-M03`).
///
/// Rejects URIs exceeding [`MAX_BLOB_URI_BYTES`], strips optional `file://localhost` /
/// `file://` prefixes case-insensitively, normalizes Windows `/C:...` drive paths, and
/// strictly percent-decodes `%HH` sequences using fallible buffer reservation.
#[cfg(feature = "std")]
pub(crate) fn decode_file_blob_uri_path(clean: &str) -> Option<alloc::string::String> {
    if clean.len() > MAX_BLOB_URI_BYTES {
        return None;
    }
    let after_scheme = if clean
        .as_bytes()
        .get(..16)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"file://localhost"))
    {
        clean.get(16..)?
    } else if clean
        .as_bytes()
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"file://"))
    {
        clean.get(7..)?
    } else if clean
        .as_bytes()
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"file:"))
    {
        clean.get(5..)?
    } else {
        return None;
    };
    #[cfg(windows)]
    let raw = {
        let bytes = after_scheme.as_bytes();
        if bytes.first() == Some(&b'/')
            && bytes.get(1).is_some_and(u8::is_ascii_alphabetic)
            && bytes.get(2) == Some(&b':')
        {
            after_scheme.get(1..)?
        } else {
            after_scheme
        }
    };
    #[cfg(not(windows))]
    let raw = after_scheme;
    if raw.is_empty() {
        return None;
    }
    let bytes = raw.as_bytes();
    let mut out: alloc::vec::Vec<u8> = alloc::vec::Vec::new();
    out.try_reserve_exact(bytes.len()).ok()?;
    let mut i = 0usize;
    while let Some(&b) = bytes.get(i) {
        if b == b'%' {
            let (Some(&h1), Some(&h2)) = (
                bytes.get(i.saturating_add(1)),
                bytes.get(i.saturating_add(2)),
            ) else {
                return None;
            };
            let hex = [h1, h2];
            let hex_str = core::str::from_utf8(&hex).ok()?;
            let decoded = u8::from_str_radix(hex_str, 16).ok()?;
            out.push(decoded);
            i = i.saturating_add(3);
        } else {
            out.push(b);
            i = i.saturating_add(1);
        }
    }
    alloc::string::String::from_utf8(out).ok()
}

/// Reads at most `max_bytes` from a `file:` blob URI using bounded chunked I/O (`R2-H01`).
///
/// Streams in fixed 8 KiB stack chunks with fallible heap growth so special files or files
/// growing concurrently cannot bypass `max_bytes` via stale `metadata().len()` values.
#[cfg(feature = "std")]
pub(crate) fn read_file_blob_bytes(
    clean: &str,
    max_bytes: usize,
) -> Result<alloc::vec::Vec<u8>, BlobReadError> {
    use std::io::Read;

    let path = decode_file_blob_uri_path(clean).ok_or(BlobReadError::OpenFailed)?;
    let mut file = std::fs::File::open(path).map_err(|_| BlobReadError::OpenFailed)?;
    let mut buf: alloc::vec::Vec<u8> = alloc::vec::Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let n = match file.read(&mut chunk) {
            Ok(0) => return Ok(buf),
            Ok(n) => n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(BlobReadError::OpenFailed),
        };
        let next_len = buf.len().saturating_add(n);
        if next_len > max_bytes {
            return Err(BlobReadError::TooLarge(next_len));
        }
        buf.try_reserve(n).map_err(|_| BlobReadError::OutOfMemory)?;
        if let Some(slice) = chunk.get(..n) {
            buf.extend_from_slice(slice);
        }
    }
}

/// Validates `xs:hexBinary` payloads and Daffodil `file:` blob URIs.
///
/// Returns `Ok(true)` when a readable `file:` blob URI passes open and metadata length checks
/// (so callers skip hex-string checks while the binary unparser streams the file bytes).
pub(super) fn validate_unparse_hex_binary(
    val: &DfdlValue,
    spec: &UnparseValueValidationSpec,
) -> DFDLResult<bool> {
    let UnparseValueValidationSpec {
        max_hex_binary_length_in_bytes,
        length_kind,
        explicit_length,
        length_units,
        is_blob,
        ..
    } = *spec;

    let check_len = |data_bytes: usize| -> DFDLResult<()> {
        if let Some(max_len) = max_hex_binary_length_in_bytes {
            if data_bytes > max_len {
                return Err(DFDLError::unparse(dfdl_core::UnparseKind::ValueOutOfRange,
                    &alloc::format!(
                        "Unparse Error: xs:hexBinary length ({}) exceeds maximum allowed length of {} bytes",
                        data_bytes, max_len
                    ),
                ));
            }
        }
        if length_kind == LengthKind::Explicit {
            if let Some(exp_len) = explicit_length {
                let exp_bits = match length_units {
                    LengthUnits::Bits => exp_len,
                    LengthUnits::Bytes | LengthUnits::Characters => exp_len.saturating_mul(8),
                };
                if data_bytes > exp_bits.div_ceil(8) {
                    let label = if is_blob {
                        "Blob length"
                    } else {
                        "xs:hexBinary calculated length"
                    };
                    return Err(DFDLError::unparse(dfdl_core::UnparseKind::ValueOutOfRange,
                        &alloc::format!(
                            "Unparse Error: {} ({} bits) exceeds explicit length ({} bits) (is greater than explicit length)",
                            label, data_bytes.saturating_mul(8), exp_bits
                        ),
                    ));
                }
            }
        }
        Ok(())
    };

    match val {
        DfdlValue::String(ref s) => {
            let clean = s.trim();
            if is_blob {
                if clean.chars().any(|c| c.is_whitespace() || c == '\'') {
                    return Err(DFDLError::unparse(
                        dfdl_core::UnparseKind::BlobUriInvalid,
                        &alloc::format!("Unparse Error: Illegal character in blob URI: {}", clean),
                    ));
                }
                if let Some((scheme, _)) = clean.split_once(':') {
                    if scheme.eq_ignore_ascii_case("file") {
                        #[cfg(feature = "std")]
                        if let Some(path) = decode_file_blob_uri_path(clean) {
                            if let Ok(file) = std::fs::File::open(path) {
                                // Reject regular files whose known length exceeds schema limits.
                                if let Ok(meta) = file.metadata() {
                                    if meta.is_file() {
                                        let len = usize::try_from(meta.len()).unwrap_or(usize::MAX);
                                        check_len(len)?;
                                    }
                                }
                                return Ok(true);
                            }
                        }
                        return Err(DFDLError::unparse(
                            dfdl_core::UnparseKind::BlobReadFailed,
                            &alloc::format!(
                                "Unparse Error: Unable to open blob for reading: {}",
                                clean
                            ),
                        ));
                    } else if scheme
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.')
                    {
                        return Err(DFDLError::unparse(
                            dfdl_core::UnparseKind::BlobUriInvalid,
                            &alloc::format!("Unparse Error: Blob URI must be a file: {}", clean),
                        ));
                    }
                } else {
                    return Err(DFDLError::unparse(
                        dfdl_core::UnparseKind::BlobUriInvalid,
                        &alloc::format!(
                            "Unparse Error: Unable to open blob for reading: {}",
                            clean
                        ),
                    ));
                }
            }
            if clean.len() % 2 != 0 {
                return Err(DFDLError::unparse(dfdl_core::UnparseKind::BlobReadFailed,
                    &alloc::format!(
                        "Unparse Error: Value {} is not a valid xs:hexBinary: even number of characters required",
                        clean
                    ),
                ));
            }
            if !clean.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(DFDLError::unparse(
                    dfdl_core::UnparseKind::ConversionFailed,
                    &alloc::format!(
                        "Unparse Error: Value {} is not a valid xs:hexBinary: invalid hex digits",
                        clean
                    ),
                ));
            }
            check_len(clean.len() / 2)?;
            Ok(false)
        }
        DfdlValue::HexBinary(ref b) => {
            check_len(b.len())?;
            Ok(false)
        }
        _ => Err(DFDLError::unparse_static(
            dfdl_core::UnparseKind::ConversionFailed,
            "Unparse Error: Value is not a valid xs:hexBinary",
        )),
    }
}

/// Validates XSD `xs:boolean` values (native booleans or canonical `"true"`/`"false"`/`"1"`/`"0"`).
pub(super) fn validate_unparse_boolean(val: &DfdlValue) -> DFDLResult<()> {
    match val {
        DfdlValue::Boolean(_) => Ok(()),
        DfdlValue::String(ref s) => {
            let trimmed = s.trim();
            if matches!(trimmed, "true" | "false" | "1" | "0") {
                Ok(())
            } else {
                Err(DFDLError::unparse(
                    dfdl_core::UnparseKind::InvalidBooleanLexical,
                    &alloc::format!(
                        "Unparse Error: Value '{}' is not a valid xs:boolean",
                        trimmed
                    ),
                ))
            }
        }
        _ => {
            let str_rep = alloc::format!("{}", val);
            let trimmed = str_rep.trim();
            if matches!(trimmed, "true" | "false" | "1" | "0") {
                Ok(())
            } else {
                Err(DFDLError::unparse(
                    dfdl_core::UnparseKind::InvalidBooleanLexical,
                    &alloc::format!(
                        "Unparse Error: Value '{}' is not a valid xs:boolean",
                        trimmed
                    ),
                ))
            }
        }
    }
}

/// Validates XSD calendar values (`xs:date`, `xs:time`, `xs:dateTime`) via stack formatting.
pub(super) fn validate_unparse_calendar(
    val: &DfdlValue,
    st: dfdl_core::infoset::DfdlSimpleType,
) -> DFDLResult<()> {
    let str_rep;
    let mut cal_buf = dfdl_core::infoset::IsoStackBuf::new();
    let clean = match val {
        DfdlValue::String(s) => s.as_str().trim(),
        DfdlValue::Time(t) => t.as_str_in(&mut cal_buf).trim(),
        DfdlValue::Date(d) => d.as_str_in(&mut cal_buf).trim(),
        DfdlValue::DateTime(dt) => dt.as_str_in(&mut cal_buf).trim(),
        _ => {
            str_rep = alloc::format!("{}", val);
            str_rep.trim()
        }
    };
    let allow_year_zero = true;
    match st {
        dfdl_core::infoset::DfdlSimpleType::Time if !is_valid_xs_time(clean) => {
            Err(DFDLError::unparse(
                dfdl_core::UnparseKind::CalendarYearOutOfRange,
                &alloc::format!("Unparse Error: Value '{}' is not a valid xs:time", clean),
            ))
        }
        dfdl_core::infoset::DfdlSimpleType::Date if !is_valid_xs_date(clean, allow_year_zero) => {
            Err(DFDLError::unparse(
                dfdl_core::UnparseKind::CalendarYearOutOfRange,
                &alloc::format!("Unparse Error: Value '{}' is not a valid xs:date", clean),
            ))
        }
        dfdl_core::infoset::DfdlSimpleType::DateTime
            if !is_valid_xs_date_time(clean, allow_year_zero) =>
        {
            Err(DFDLError::unparse(
                dfdl_core::UnparseKind::CalendarYearOutOfRange,
                &alloc::format!(
                    "Unparse Error: Value '{}' is not a valid xs:dateTime",
                    clean
                ),
            ))
        }
        _ => Ok(()),
    }
}

/// Validates arbitrary-precision `xs:decimal`, `xs:integer`, and `xs:nonNegativeInteger` values.
pub(super) fn validate_unparse_decimal_or_integer(
    val: &DfdlValue,
    st: dfdl_core::infoset::DfdlSimpleType,
) -> DFDLResult<()> {
    let str_rep;
    let trimmed = match val {
        DfdlValue::Decimal(s) | DfdlValue::String(s) => s.trim(),
        _ => {
            str_rep = alloc::format!("{}", val);
            str_rep.trim()
        }
    };
    match st {
        dfdl_core::infoset::DfdlSimpleType::NonNegativeInteger => {
            let is_neg_zero = trimmed
                .strip_prefix('-')
                .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b == b'0'));
            let unsigned_body = trimmed.strip_prefix('+').unwrap_or(trimmed);
            let ok = is_neg_zero
                || (!trimmed.starts_with('-')
                    && !trimmed.contains('.')
                    && !unsigned_body.is_empty()
                    && unsigned_body.chars().all(|c| c.is_ascii_digit()));
            if !ok {
                return Err(DFDLError::unparse(dfdl_core::UnparseKind::ValueOutOfRange,
                    &alloc::format!(
                        "Unparse Error: Value {} is not a valid xs:nonNegativeInteger (out of range for type xs:nonNegativeInteger)",
                        trimmed
                    ),
                ));
            }
            Ok(())
        }
        dfdl_core::infoset::DfdlSimpleType::Integer => {
            let int_body = trimmed
                .strip_prefix('+')
                .or_else(|| trimmed.strip_prefix('-'))
                .unwrap_or(trimmed);
            if trimmed.contains('.')
                || int_body.is_empty()
                || !int_body.chars().all(|c| c.is_ascii_digit())
            {
                return Err(DFDLError::unparse(
                    dfdl_core::UnparseKind::ConversionFailed,
                    &alloc::format!("Unparse Error: Value {} is not a valid xs:integer", trimmed),
                ));
            }
            Ok(())
        }
        _ => {
            if !dfdl_kernel::shared::coercion::is_valid_decimal_lexical(trimmed, true) {
                return Err(DFDLError::unparse(
                    dfdl_core::UnparseKind::ConversionFailed,
                    &alloc::format!("Unparse Error: Value {} is not a valid xs:decimal", trimmed),
                ));
            }
            Ok(())
        }
    }
}

/// Verifies explicit binary integer and scaled-decimal bit-width bounds.
///
/// Active only when `representation="binary"`, `binaryNumberRep="binary"`,
/// `lengthKind="explicit"`, and `explicit_length` resolves to a bit width in `[1..=63]`
/// (lengths `0` or `>= 64` bits are skipped because all standard Rust integer types fit in 64+ bits).
///
/// For `xs:decimal` values stored as `DfdlValue::Decimal`, applies `binary_decimal_virtual_point`
/// via `scale_decimal_string_exact` before checking whether the resulting integer magnitude fits:
/// - **Unsigned** (`!effective_binary_signed`): `[0, 2^bits - 1]`.
/// - **Signed, 1 bit**: `[-1, 1]` (permissive 1-bit edge case).
/// - **Signed, 2..=63 bits**: `[-2^(bits-1), 2^(bits-1) - 1]`, or `[-2^(bits-1), 2^bits - 1]`
///   when `has_output_value_calc` is `true` so OVC expressions may supply unsigned bit patterns
///   (for example, `255` into an 8-bit `xs:int`).
///
/// # Arguments
///
/// - `val`: Scalar infoset value to bounds-check.
/// - `st`: Element's schema simple type (`DfdlSimpleType`).
/// - `representation`: Physical representation (`Binary` required to run).
/// - `binary_number_rep`: Binary encoding (`Binary` required to run).
/// - `length_kind`: Element `dfdl:lengthKind` (`Explicit` required to run).
/// - `explicit_length`: Explicit `dfdl:length` magnitude in `length_units`, if known.
/// - `length_units`: Units (`Bits`, `Bytes`, `Characters`) of `explicit_length`.
/// - `decimal_signed`: Whether `dfdl:decimalSigned="yes"` for `xs:decimal`.
/// - `binary_decimal_virtual_point`: Base-10 virtual decimal scaling exponent for `xs:decimal`.
/// - `has_output_value_calc`: `true` if `dfdl:outputValueCalc` computes this element.
///
/// # Returns
///
/// `Ok(())` if the check is inapplicable or `val` fits in `bits`; `Err(DFDLError)` with
/// `DFDLErrorKind::Unparse` on overflow or out-of-range sign.
///
/// # Errors
///
/// Returns `DFDLErrorKind::Unparse` if:
/// - `val` is a `Decimal` whose `scale_decimal_string_exact` call fails or overflows `u128`/`i128`.
/// - Unsigned `val` falls outside `[0, 2^bits - 1]`.
/// - 1-bit signed `val` falls outside `[-1, 1]`.
/// - `2..=63`-bit signed `val` falls outside `[min_val, max_val]`.
///
/// # Edge Cases
///
/// - **Bit lengths `0` or `>= 64`**: Skipped immediately; 64-bit+ binary fields are already
///   bounded by XSD type limits checked earlier in `validate_unparse_value_core`.
/// - **OVC unsigned bit patterns**: When `has_output_value_calc` is `true`, signed types allow
///   values up to `2^bits - 1` (not just `2^(bits-1) - 1`) so computed bit masks pass.
/// - **`LengthUnits::Characters`**: Treated identically to `LengthUnits::Bytes` (`* 8` bits)
///   for explicit binary integer sizing.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
pub(super) fn check_explicit_binary_int_bit_bounds_core(
    val: &DfdlValue,
    st: &dfdl_core::infoset::DfdlSimpleType,
    spec: &UnparseValueValidationSpec,
) -> DFDLResult<()> {
    let UnparseValueValidationSpec {
        representation,
        binary_number_rep,
        length_kind,
        explicit_length,
        length_units,
        decimal_signed,
        binary_decimal_virtual_point,
        has_output_value_calc,
        ..
    } = *spec;
    // Only two's-complement / unsigned binary integers with explicit length have variable bit bounds.
    // Text, BCD, Packed, and variable-length elements do not enforce fixed N-bit integer capacity here.
    if representation != Representation::Binary
        || binary_number_rep != BinaryNumberRep::Binary
        || length_kind != LengthKind::Explicit
    {
        return Ok(());
    }
    // Dynamic or unresolved explicit lengths cannot be bounds-checked statically at this stage.
    let Some(explicit_len) = explicit_length else {
        return Ok(());
    };
    // Convert explicit length to bit width; skip 0-bit or >= 64-bit fields (covered by XSD type bounds).
    let bits = match length_units {
        // Length is already specified in bits.
        LengthUnits::Bits => explicit_len,
        // Bytes and characters convert to bits via saturating multiplication by 8.
        LengthUnits::Bytes | LengthUnits::Characters => explicit_len.saturating_mul(8),
    };
    // 0-bit fields hold no value bits, and 64+ bit fields fit all native 64-bit XSD integers.
    if bits == 0 || bits >= 64 {
        return Ok(());
    }
    // Determine effective signedness: `decimalSigned` only affects `xs:decimal`.
    let eff_signed = dfdl_core::util::effective_binary_signed(*st, decimal_signed);
    // For `xs:decimal` stored as text, shift by `binaryDecimalVirtualPoint` to obtain the exact
    // underlying integer value that will be encoded into `bits` (positive shifts multiply by
    // 10^vp; negative shifts require trailing zeros so no fractional precision is lost).
    let scaled_i128_opt = if *st == dfdl_core::infoset::DfdlSimpleType::Decimal {
        if let DfdlValue::Decimal(s) = val {
            // Shift decimal digits by `binary_decimal_virtual_point`; fails if non-integer remainder remains.
            let (is_neg, scaled_digits) =
                dfdl_core::util::scale_decimal_string_exact(s, binary_decimal_virtual_point)?;
            // Parse the unsigned scaled integer magnitude; overflow beyond `u128` cannot fit in < 64 bits.
            let abs_u128 = scaled_digits.parse::<u128>().map_err(|_| {
                // Report scaled decimal overflow against the target bit count.
                DFDLError::unparse(
                    dfdl_core::UnparseKind::ValueOutOfRange,
                    &alloc::format!(
                        "Unparse Error: Value {} cannot fit in binary number {} bit(s)",
                        val,
                        bits
                    ),
                )
            })?;
            // Convert unsigned magnitude to signed `i128` without overflow; `abs_u128 == 2^127` with
            // `is_neg == true` cannot occur from a `< 64`-bit field and safely maps to an error.
            let signed = i128::try_from(abs_u128)
                .ok()
                .and_then(|v| if is_neg { v.checked_neg() } else { Some(v) })
                .ok_or_else(|| {
                    // Reject values exceeding `i128` range (well past any `< 64`-bit field).
                    DFDLError::unparse(
                        dfdl_core::UnparseKind::ValueOutOfRange,
                        &alloc::format!(
                            "Unparse Error: Value {} cannot fit in binary number {} bit(s)",
                            val,
                            bits
                        ),
                    )
                })?;
            Some(signed)
        } else {
            // Non-`Decimal` variant on a `Decimal` element (e.g. integer literal) checks directly.
            val.as_i128()
        }
    } else {
        // Standard integer elements extract their `i128` magnitude directly without virtual-point scaling.
        val.as_i128()
    };
    // Non-integral values (e.g., floats) do not apply to integer bit-bounds checking.
    let Some(v_i128) = scaled_i128_opt else {
        return Ok(());
    };
    // Invert `eff_signed` for readability in the signed/unsigned range check below.
    let is_unsigned = !eff_signed;

    if is_unsigned {
        // Unsigned N-bit range: `[0, 2^N - 1]`. Safe shift since `1 <= bits <= 63`.
        let max_val = (1_i128 << bits).saturating_sub(1);
        if v_i128 < 0 || v_i128 > max_val {
            // Report unsigned binary bit-width violation.
            return Err(DFDLError::unparse(
                dfdl_core::UnparseKind::General,
                &alloc::format!(
                    "Unparse Error: Value {} cannot fit in unsigned binary number {} bit(s)",
                    val,
                    bits
                ),
            ));
        }
    } else if bits == 1 {
        // 1-bit signed edge case: permits `-1`, `0`, or `1` (both signed `-1` and OVC unsigned `1`)
        // without requiring a separate `has_output_value_calc` branch.
        if !(-1..=1).contains(&v_i128) {
            // Reject magnitudes outside `[-1, 1]` for a 1-bit signed field.
            return Err(DFDLError::unparse(
                dfdl_core::UnparseKind::General,
                &alloc::format!(
                    "Unparse Error: Value {} cannot fit in signed binary number {} bit(s)",
                    val,
                    bits
                ),
            ));
        }
    } else {
        // Compute half-range `2^(bits - 1)` safely for `2 <= bits < 64` (shift amount `1..=62`
        // cannot overflow `i128`, and `checked_shl` + `unwrap_or(0)` avoids panics).
        let half = 1_i128
            .checked_shl((bits.saturating_sub(1)) as u32)
            .unwrap_or(0);
        // Two's-complement minimum is `-2^(bits - 1)`.
        let min_val = 0_i128.saturating_sub(half);
        // Signed two's-complement N-bit range is [-2^(N-1), 2^(N-1) - 1], except for OVC
        // elements where DFDL allows unsigned bit-pattern values (e.g., 255 in 8-bit xs:int).
        let max_val = if has_output_value_calc {
            // OVC upper bound permits full unsigned `2^bits - 1`.
            1_i128
                .checked_shl(bits as u32)
                .unwrap_or(i128::MAX)
                .saturating_sub(1)
        } else {
            // Standard signed two's-complement upper bound `2^(bits - 1) - 1`.
            half.saturating_sub(1)
        };
        // Reject values below `min_val` or above `max_val`.
        if v_i128 < min_val || v_i128 > max_val {
            // Report signed binary bit-width violation.
            return Err(DFDLError::unparse(
                dfdl_core::UnparseKind::General,
                &alloc::format!(
                    "Unparse Error: Value {} cannot fit in signed binary number {} bit(s)",
                    val,
                    bits
                ),
            ));
        }
    }
    Ok(())
}

/// Validates whether `clean` conforms to the XSD `xs:time` lexical representation.
///
/// Delegates to `kernel::shared::calendar::parse_xsd_time_str`, accepting `hh:mm:ss[.fff][Z|±hh:mm]`.
///
/// # Arguments
///
/// - `clean`: Whitespace-trimmed candidate `xs:time` string.
///
/// # Returns
///
/// `true` if `clean` parses as a valid `xs:time`, else `false`.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`time`)
#[inline]
fn is_valid_xs_time(clean: &str) -> bool {
    // Delegate to the shared ISO-8601 / XSD time parser in `kernel::shared::calendar`,
    // discarding parsed components since unparse validation only checks lexical validity.
    dfdl_kernel::shared::calendar::parse_xsd_time_str(clean).is_some()
}

/// Validates whether `clean` conforms to the XSD `xs:date` lexical representation.
///
/// Delegates to `kernel::shared::calendar::parse_xsd_date_str` with configurable proleptic year `0000`
/// support (`allow_year_zero`).
///
/// # Arguments
///
/// - `clean`: Whitespace-trimmed candidate `xs:date` string.
/// - `allow_year_zero`: When `true`, accepts XSD 1.1 / proleptic ISO-8601 year `0000` (1 BC).
///
/// # Returns
///
/// `true` if `clean` parses as a valid `xs:date`, else `false`.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`date`)
#[inline]
fn is_valid_xs_date(clean: &str, allow_year_zero: bool) -> bool {
    // Delegate to the shared ISO-8601 / XSD date parser in `kernel::shared::calendar`
    // with the caller's proleptic year-zero policy.
    dfdl_kernel::shared::calendar::parse_xsd_date_str(clean, allow_year_zero).is_some()
}

/// Validates whether `clean` conforms to the XSD `xs:dateTime` lexical representation.
///
/// Delegates to `kernel::shared::calendar::parse_xsd_datetime_str` with configurable proleptic year `0000`
/// support (`allow_year_zero`).
///
/// # Arguments
///
/// - `clean`: Whitespace-trimmed candidate `xs:dateTime` string.
/// - `allow_year_zero`: When `true`, accepts XSD 1.1 / proleptic ISO-8601 year `0000` (1 BC).
///
/// # Returns
///
/// `true` if `clean` parses as a valid `xs:dateTime`, else `false`.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`dateTime`)
#[inline]
fn is_valid_xs_date_time(clean: &str, allow_year_zero: bool) -> bool {
    // Delegate to the shared ISO-8601 / XSD dateTime parser in `kernel::shared::calendar`
    // with the caller's proleptic year-zero policy.
    dfdl_kernel::shared::calendar::parse_xsd_datetime_str(clean, allow_year_zero).is_some()
}
