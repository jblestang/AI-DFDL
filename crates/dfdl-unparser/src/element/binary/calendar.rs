//! Binary BCD/packed/seconds/milliseconds calendar unparsing.

extern crate alloc;
use alloc::vec::Vec;

use crate::UnparserEngine;
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::io::traits::ByteOrder;
use dfdl_sir::semantic::SemanticTerm;
use dfdl_sir::types::{BinaryCalendarRep, LengthKind, LengthUnits};

impl<'a> UnparserEngine<'a> {
    /// Evaluates a potentially dynamic string-valued calendar property (e.g., `calendarLanguage`
    /// or `calendarTimeZone`) on `term`, returning an owned `String` when set.
    ///
    /// Delegates to `eval_sir_string_prop_opt` so both static schema literals and compiled DFDL
    /// expressions (`{ ... }`) resolve uniformly, then converts any borrowed `Cow` into `String`.
    ///
    /// # Arguments
    ///
    /// - `term`: Schema [`SemanticTerm`] owning the calendar property or dynamic expression.
    /// - `prop_name`: DFDL property name used for dynamic expression lookup.
    /// - `static_val`: Fallback static property string from the compiled calendar plan.
    ///
    /// # Returns
    ///
    /// `Ok(Some(value))` if a static or dynamic value is present, or `Ok(None)` if unset.
    ///
    /// # Errors
    ///
    /// Propagates dynamic DFDL expression evaluation errors from `eval_sir_string_prop_opt`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) (Calendar properties)
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL expressions)
    fn eval_calendar_prop_opt(
        &mut self,
        term: &SemanticTerm,
        prop_key: dfdl_sir::semantic::DynamicPropertyKey,
        static_val: Option<&str>,
    ) -> DFDLResult<Option<alloc::string::String>> {
        self.eval_sir_string_prop_opt(term, prop_key, static_val)
            .map(|o| o.map(alloc::borrow::Cow::into_owned))
    }

    /// Writes `pad_count` leading pad nibbles (`pad_nibble`) followed by `digits` nibbles
    /// (`0..=15` each) to `self.writer`, packing aligned nibble pairs into 8-bit bytes.
    ///
    /// When the total nibble count `(pad_count + digits.len())` is odd, emits the leading
    /// 4-bit nibble first so all remaining nibbles align into full 8-bit byte writes.
    ///
    /// # Arguments
    ///
    /// - `pad_count`: Number of leading high-order pad nibbles to prepend.
    /// - `pad_nibble`: Nibble value (`0x00` for BCD/Packed, `0x0F` for IBM 4690) emitted for each pad slot.
    /// - `digits`: Sequence of nibble values (0..=9 digits and optional trailing packed sign nibble).
    ///
    /// # Returns
    ///
    /// `Ok(())` once all `4 * (pad_count + digits.len())` bits are written.
    ///
    /// # Errors
    ///
    /// Propagates any `BitWriter::write_bits` failure.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) (Binary calendar nibble layout)
    fn write_calendar_nibbles(
        &mut self,
        pad_count: usize,
        pad_nibble: u8,
        digits: &[u8],
    ) -> DFDLResult<()> {
        let total = pad_count.saturating_add(digits.len());
        // Virtual index lookup spanning `[0..pad_count)` pad nibbles and `[pad_count..total)` digits.
        let get_digit = |i: usize| -> u8 {
            if i < pad_count {
                pad_nibble
            } else {
                digits
                    .get(i.saturating_sub(pad_count))
                    .copied()
                    .unwrap_or(0)
            }
        };
        let mut idx = 0usize;
        // For odd total nibble counts, write the leading high nibble as 4 bits to byte-align the rest.
        if !total.is_multiple_of(2) {
            self.writer.write_bits(u64::from(get_digit(0) & 0x0F), 4)?;
            idx = 1;
        }
        // Pack consecutive (high, low) nibble pairs into single 8-bit writes (MSN first).
        while idx < total {
            let high = get_digit(idx);
            let low = get_digit(idx.saturating_add(1));
            let byte = (high << 4) | (low & 0x0F);
            self.writer.write_bits(u64::from(byte), 8)?;
            idx = idx.saturating_add(2);
        }
        Ok(())
    }
}

/// Stack-allocated BCD/packed calendar digit buffer avoiding heap `Vec` for common `<= 32`-digit widths.
///
/// Stores numeric nibble values (`0..=15`) inline on the stack up to 32 nibbles (covering all
/// standard `yyyyMMddHHmmssSSS` and packed sign formats), automatically spilling to `Heap`
/// only when `try_from_ascii` or `try_push` exceeds 32 nibbles.
enum CalendarDigits {
    /// Inline fixed-capacity stack buffer used for calendar representations up to 32 nibbles.
    ///
    /// - `buf`: Fixed 32-byte nibble storage; only indices `0..len` are populated (`0..=15` each).
    /// - `len`: Number of active nibbles currently stored in `buf` (`0..=32`).
    Inline { buf: [u8; 32], len: usize },
    /// Heap-allocated fallback buffer used when formatted calendar nibbles exceed 32 entries.
    Heap(Vec<u8>),
}

impl CalendarDigits {
    /// Constructs an inline `CalendarDigits` buffer pre-populated with exactly 6 nibbles
    /// (used by the 6-digit `HHmmss`/`hhmmss` fast-path).
    ///
    /// # Arguments
    ///
    /// - `digits`: Six numeric nibble values (`0..=9`).
    ///
    /// # Returns
    ///
    /// `CalendarDigits::Inline` with `len = 6`.
    fn from_inline6(digits: [u8; 6]) -> Self {
        let mut buf = [0u8; 32];
        // Copy all 6 fast-path nibbles into the front of the 32-byte inline stack array.
        if let Some(dst) = buf.get_mut(..6) {
            dst.copy_from_slice(&digits);
        }
        Self::Inline { buf, len: 6 }
    }

    /// Converts an ASCII digit slice (`'0'..='9'`) into numeric nibble bytes (`0..=9`),
    /// using stack storage for lengths `<= 32` and checked `Vec` allocation beyond that.
    ///
    /// # Arguments
    ///
    /// - `digits`: Verified ASCII decimal digit string.
    ///
    /// # Returns
    ///
    /// `CalendarDigits::Inline` if `digits.len() <= 32`, otherwise `CalendarDigits::Heap`.
    ///
    /// # Errors
    ///
    /// Returns a capacity error from `dfdl_core::util::try_push` if heap allocation fails on
    /// unusually long patterns (`> 32` digits).
    fn try_from_ascii(digits: &str) -> DFDLResult<Self> {
        // Keep common <= 32-digit timestamps entirely on the stack.
        if digits.len() <= 32 {
            let mut buf = [0u8; 32];
            // Convert each ASCII digit `'0'..='9'` to numeric nibble `0..=9`.
            for (idx, b) in digits.bytes().enumerate() {
                if let Some(slot) = buf.get_mut(idx) {
                    *slot = b.saturating_sub(b'0');
                }
            }
            return Ok(Self::Inline {
                buf,
                len: digits.len(),
            });
        }
        // Spill to bounded heap vector when calendar pattern exceeds 32 digits.
        let mut out = Vec::with_capacity(digits.len());
        for b in digits.bytes() {
            dfdl_core::util::try_push(&mut out, b.saturating_sub(b'0'))?;
        }
        Ok(Self::Heap(out))
    }

    /// Returns a slice view over the populated nibbles in either inline or heap storage.
    ///
    /// # Returns
    ///
    /// Contiguous `&[u8]` slice of nibble values (`0..=15`).
    fn as_slice(&self) -> &[u8] {
        match self {
            // Restrict slice to `0..*len` for inline buffers; `get(..)` avoids panic if invariant breaks.
            Self::Inline { buf, len } => buf.get(..*len).unwrap_or(&[]),
            Self::Heap(v) => v.as_slice(),
        }
    }

    /// Appends a single nibble `b` (typically a packed trailing sign nibble), promoting
    /// `Inline` storage to `Heap` if `len` reaches 32.
    ///
    /// # Arguments
    ///
    /// - `b`: Nibble byte (`0..=15`) to append.
    ///
    /// # Returns
    ///
    /// `Ok(())` on success.
    ///
    /// # Errors
    ///
    /// Returns a memory-limit error from `dfdl_core::util::try_push` if heap promotion or push fails.
    fn try_push(&mut self, b: u8) -> DFDLResult<()> {
        match self {
            Self::Inline { buf, len } => {
                // Append in place while inline capacity remains.
                if let Some(slot) = buf.get_mut(*len) {
                    *slot = b;
                    *len = len.saturating_add(1);
                    return Ok(());
                }
                // Inline buffer is full (32 nibbles): migrate contents to heap Vec before pushing `b`.
                let mut v = Vec::with_capacity(64);
                for &sb in buf.iter() {
                    dfdl_core::util::try_push(&mut v, sb)?;
                }
                dfdl_core::util::try_push(&mut v, b)?;
                *self = Self::Heap(v);
                Ok(())
            }
            // Already heap-backed: push directly with checked capacity guard.
            Self::Heap(v) => dfdl_core::util::try_push(v, b),
        }
    }
}

impl<'a> UnparserEngine<'a> {
    /// Formats a calendar `DfdlValue` into BCD/packed numeric digits according to `term`'s
    /// `dfdl:calendarPattern`, `calendarLanguage`, and `calendarTimeZone`.
    ///
    /// Validates explicit pattern syntax against `binaryCalendarRep`, resolves implicit ICU
    /// patterns (`yyyyMMdd`, `HHmmss`, `yyyyMMddHHmmss`), uses a zero-allocation 6-digit
    /// fast-path for standard `HHmmss`/`hhmmss` times, and ensures the formatted output contains
    /// only ASCII decimal digits.
    ///
    /// # Arguments
    ///
    /// - `val`: Calendar `DfdlValue` (`Date`, `Time`, or `DateTime`) used to select implicit
    ///   patterns and simple-type validation rules.
    /// - `s_val`: Canonical ISO-8601 calendar string representation of `val`.
    /// - `term`: Schema [`SemanticTerm`] owning the `CalendarPlan` and dynamic properties.
    ///
    /// # Returns
    ///
    /// [`CalendarDigits`] containing one `0..=9` byte per formatted digit.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` for missing explicit patterns or invalid
    /// binary calendar pattern tokens/language, or `DFDLErrorKind::Unparse` if calendar
    /// formatting fails or yields non-digit characters.
    ///
    /// # 6-Digit Time Fast-Path
    ///
    /// Unzoned `"HH:MM:SS"` values (excluding `"24:..."` midnight rollover) formatted under
    /// `"HHmmss"` or `"hhmmss"` with empty/`"UTC"` timezone bypass general calendar formatting
    /// and populate a 6-nibble stack buffer directly.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) (`dfdl:calendarPattern`, `dfdl:calendarLanguage`, `dfdl:calendarTimeZone`)
    /// - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) (Binary calendar digit patterns)
    fn collect_binary_calendar_digits(
        &mut self,
        val: &DfdlValue,
        s_val: &str,
        term: &SemanticTerm,
    ) -> DFDLResult<CalendarDigits> {
        let cal_opt = term.calendar_plan(self.core.schema);
        let pat_raw = cal_opt.and_then(|c| c.pattern_raw.as_deref());
        // Require a non-empty `calendarPattern` when `calendarPatternKind="explicit"`.
        if cal_opt.is_some_and(|c| c.pattern_kind_explicit) && pat_raw.is_none_or(str::is_empty) {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidCalendarConfig,
                "Schema Definition Error: dfdl:calendarPattern must be specified when calendarPatternKind is 'explicit'",
            ));
        }
        let cal_rep = cal_opt.map(|c| c.binary_rep).unwrap_or_default();
        // Validate pattern tokens for packed/BCD/IBM4690 calendar representations (digits-only tokens).
        if let Some(p) = pat_raw {
            if !p.is_empty()
                && matches!(
                    cal_rep,
                    BinaryCalendarRep::Packed
                        | BinaryCalendarRep::Bcd
                        | BinaryCalendarRep::Ibm4690Packed
                )
            {
                // Validate binary pattern tokens (packed/BCD calendars disallow literal/alphabetic tokens).
                let rep_name = match cal_rep {
                    BinaryCalendarRep::Packed => "packed",
                    BinaryCalendarRep::Ibm4690Packed => "ibm4690Packed",
                    _ => "bcd",
                };
                // Determine target XSD calendar simple type for pattern token validation.
                let cal_st = match val {
                    DfdlValue::Date(_) => dfdl_core::infoset::DfdlSimpleType::Date,
                    DfdlValue::Time(_) => dfdl_core::infoset::DfdlSimpleType::Time,
                    _ => dfdl_core::infoset::DfdlSimpleType::DateTime,
                };
                // Reuse the compile-time CompiledCalendarPattern when present to avoid
                // re-parsing the pattern through Pest on every binary calendar field.
                if let Some(compiled) = cal_opt
                    .and_then(|c| c.compiled_pattern.as_ref())
                    .filter(|c| c.raw == p)
                {
                    compiled.validate_binary_tokens(cal_st, rep_name)?;
                    compiled.validate_for_type(cal_st)?;
                } else {
                    // Fallback: parse and validate the pattern string dynamically.
                    dfdl_sir::common::validate_binary_calendar_pattern(p, cal_st, rep_name)?;
                }
            }
        }
        // Select DFDL §13.11 implicit patterns when no explicit pattern string is provided.
        let implicit_pat = match val {
            DfdlValue::Date(_) => "yyyyMMdd",
            DfdlValue::Time(_) => "HHmmss",
            _ => "yyyyMMddHHmmss",
        };
        // Prefer explicit non-empty `pattern_raw` over the type-specific implicit pattern.
        let pat = match pat_raw {
            Some(p) if !p.is_empty() => p,
            _ => implicit_pat,
        };
        // Resolve and validate `dfdl:calendarLanguage` (skipping validation for default "en").
        let lang_ref = self.eval_calendar_prop_opt(
            term,
            dfdl_sir::semantic::DynamicPropertyKey::CalendarLanguage,
            cal_opt.and_then(|c| c.language.as_deref()),
        )?;
        if let Some(ref lang) = lang_ref {
            let prevalidated = cal_opt.is_some_and(|c| {
                c.static_locale_tz_validated && c.language.as_deref() == Some(lang.as_str())
            });
            // Non-English language tags must conform to BCP-47/DFDL calendarLanguage syntax.
            if lang != "en" && !prevalidated {
                dfdl_kernel::shared::calendar::validate_calendar_language_syntax(lang)?;
            }
        }
        // Resolve optional `dfdl:calendarTimeZone` (static or dynamic DFDL expression).
        let tz_ref = self.eval_calendar_prop_opt(
            term,
            dfdl_sir::semantic::DynamicPropertyKey::CalendarTimeZone,
            cal_opt.and_then(|c| c.time_zone_raw.as_deref()),
        )?;
        // Fast-path: When effective pattern is standard "HHmmss" or "hhmmss" with no non-UTC timezone override,
        // extract the 6 digits of unzoned "HH:MM:SS" directly into stack storage without heap allocation.
        let s_trimmed = s_val.trim();
        if matches!(pat, "HHmmss" | "hhmmss")
            && tz_ref.as_deref().is_none_or(|t| t.is_empty() || t == "UTC")
            && !s_trimmed.starts_with("24:")
        {
            // Match exact 8-byte "HH:MM:SS" layout (no fractional seconds or zone suffix).
            if let [h1, h2, b':', m1, m2, b':', s1, s2] = *s_trimmed.as_bytes() {
                let digits = [h1, h2, m1, m2, s1, s2];
                // Reject non-digit characters early before arithmetic.
                if !digits.iter().all(u8::is_ascii_digit) {
                    return Err(DFDLError::unparse(
                        dfdl_core::UnparseKind::InvalidCalendarValue,
                        &alloc::format!("Unparse Error: Invalid calendar value '{}'", s_val),
                    ));
                }
                // Decode two-digit hour, minute, and second components.
                let hh = h1
                    .saturating_sub(b'0')
                    .saturating_mul(10)
                    .saturating_add(h2.saturating_sub(b'0'));
                let mm = m1
                    .saturating_sub(b'0')
                    .saturating_mul(10)
                    .saturating_add(m2.saturating_sub(b'0'));
                let ss = s1
                    .saturating_sub(b'0')
                    .saturating_mul(10)
                    .saturating_add(s2.saturating_sub(b'0'));
                // Enforce valid ISO wall-clock component bounds (00..23, 00..59, 00..59).
                if hh >= 24 || mm >= 60 || ss >= 60 {
                    return Err(DFDLError::unparse(
                        dfdl_core::UnparseKind::InvalidCalendarValue,
                        &alloc::format!("Unparse Error: Invalid calendar value '{}'", s_val),
                    ));
                }
                // Map 24-hour `hh` to 12-hour `1..=12` when pattern uses lowercase `hhmmss`.
                let (d0, d1) = if pat == "hhmmss" {
                    let h12 = match hh.checked_rem(12) {
                        Some(0) | None => 12u8,
                        Some(v) => v,
                    };
                    (h12 / 10, h12 % 10)
                } else {
                    (h1.saturating_sub(b'0'), h2.saturating_sub(b'0'))
                };
                // Return stack-allocated 6-nibble buffer without any heap allocation.
                return Ok(CalendarDigits::from_inline6([
                    d0,
                    d1,
                    m1.saturating_sub(b'0'),
                    m2.saturating_sub(b'0'),
                    s1.saturating_sub(b'0'),
                    s2.saturating_sub(b'0'),
                ]));
            }
        }
        // General calendar formatting path using precompiled pattern AST when available.
        let compiled_pat = pat_raw
            .filter(|p| !p.is_empty())
            .and_then(|_| cal_opt.and_then(|c| c.compiled_pattern.as_ref()));
        let formatted = dfdl_kernel::shared::calendar::format_calendar_with_compiled_opts(
            s_val,
            pat,
            &dfdl_kernel::shared::calendar::CalendarFormatOpts {
                compiled_pattern_opt: compiled_pat,
                lang_opt: lang_ref.as_deref(),
                tz_override_opt: tz_ref.as_deref(),
                first_day_of_week: cal_opt.map(|c| c.first_day_of_week).unwrap_or_default(),
                days_in_first_week: cal_opt.map_or(1, |c| c.days_in_first_week),
                observe_dst: cal_opt.is_none_or(|c| c.observe_dst),
            },
        )?;
        // Binary nibble calendars cannot encode separators, letters, or empty outputs.
        if formatted.is_empty() || !formatted.bytes().all(|b| b.is_ascii_digit()) {
            return Err(DFDLError::unparse(dfdl_core::UnparseKind::InvalidCalendarValue,
                &alloc::format!(
                    "Unparse Error: Binary calendar formatted value '{}' contains non-digit characters",
                    formatted
                ),
            ));
        }
        CalendarDigits::try_from_ascii(&formatted)
    }

    /// Unparses a binary calendar value (`xs:dateTime`, `xs:date`, or `xs:time`) according to
    /// `dfdl:binaryCalendarRep`.
    ///
    /// Supports five binary calendar encodings:
    /// - `bcd` and `ibm4690Packed`: formats digits via `collect_binary_calendar_digits` and pads
    ///   leading nibbles with `0x00` (BCD) or `0x0F` (IBM 4690).
    /// - `packed`: formats digits, appends a positive or zero packed sign nibble (default `0x0C`
    ///   or custom `dfdl:binaryPackedSignCodes`), trims redundant leading zero nibbles when
    ///   fitting an explicit or even-byte boundary, and pads leading nibbles with `0x00`.
    /// - `binarySeconds` and `binaryMilliseconds` (`xs:dateTime` only): computes signed 32-bit
    ///   seconds or 64-bit milliseconds relative to `dfdl:binaryCalendarEpoch` (default
    ///   `1970-01-01T00:00:00+00:00`), honoring timezone offsets and `dfdl:byteOrder`.
    ///
    /// # Arguments
    ///
    /// - `val`: Calendar `DfdlValue` (`DateTime`, `Date`, or `Time`).
    /// - `s_val`: Canonical ISO-8601 string rendering of `val` (e.g. from `IsoStackBuf`).
    /// - `term`: Schema [`SemanticTerm`] supplying calendar, framing, and byte-order properties.
    ///
    /// # Returns
    ///
    /// `Ok(())` once the encoded binary calendar bytes or nibbles have been emitted.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` for illegal `lengthKind` / `lengthUnits` /
    /// `calendarPatternKind` combinations or invalid `binaryCalendarEpoch`, and `DFDLErrorKind::Unparse`
    /// for explicit length overflows, invalid runtime calendar values, or 32-bit `binarySeconds`
    /// overflow.
    ///
    /// # Packed Calendar Trimming & Padding
    ///
    /// When `binaryCalendarRep="packed"` produces a leading `'0'` digit nibble solely because
    /// the formatted digit count + trailing sign nibble is one nibble wider than an explicit
    /// nibble count or an even-byte boundary, that redundant leading `'0'` is stripped before
    /// computing `pad_count`.
    ///
    /// # Epoch Timestamp Normalization
    ///
    /// For `binarySeconds` / `binaryMilliseconds`, when `binaryCalendarEpoch` and the runtime
    /// `xs:dateTime` value carry identical timezone tokens (including both unzoned), their
    /// wall-clock timestamps are subtracted directly; otherwise both are shifted to UTC
    /// milliseconds via `offset_minutes * 60_000`.
    ///
    /// # Representation Quick Reference
    ///
    /// - `Bcd`: 4-bit digits only, `0x00` left-padding, minimum 4 bits (explicit) or byte-aligned.
    /// - `Ibm4690Packed`: 4-bit digits only, `0x0F` left-padding, minimum 4 bits.
    /// - `Packed`: 4-bit digits + trailing sign nibble (`p_nib`/`z_nib`), `0x00` left-padding,
    ///   minimum 8 bits when explicit length is in bits.
    /// - `BinarySeconds`: 32-bit signed integer seconds since `binaryCalendarEpoch`.
    /// - `BinaryMilliseconds`: 64-bit signed integer milliseconds since `binaryCalendarEpoch`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) (Binary calendar representation)
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Packed / BCD / IBM4690 formats)
    pub(crate) fn unparse_binary_calendar_val(
        &mut self,
        val: &DfdlValue,
        s_val: &str,
        term: &SemanticTerm,
    ) -> DFDLResult<()> {
        // P5: Surface any lazily deferred static binary calendar framing SDE first.
        self.core.schema.check_deferred_sde(term.id, false)?;
        let eff_len_kind = self.eff_length_kind(term);
        let cal_opt = term.calendar_plan(self.core.schema);
        let cal_rep = cal_opt.map(|c| c.binary_rep).unwrap_or_default();
        let explicit_len_opt = self.resolve_explicit_length(term)?;
        // Classify length-expression or prefixed errors as runtime Unparse Errors.
        let (rt_len_err_kind, rt_len_prefix) = self.binary_length_error_context(term, eff_len_kind);
        let requested_nibbles =
            dfdl_kernel::shared::calendar::binary::validate_binary_calendar_framing(
                &dfdl_kernel::shared::calendar::binary::BinaryCalendarFramingInput {
                    cal_opt,
                    cal_rep,
                    simple_type: None,
                    eff_len_kind,
                    length_units: term.framing.length_units,
                    eff_units: term.framing.length_units,
                    explicit_len_opt,
                    rt_len_err_kind,
                    rt_len_prefix,
                },
            )?;

        match cal_rep {
            BinaryCalendarRep::Bcd | BinaryCalendarRep::Ibm4690Packed => {
                // Collect formatted decimal digits and pad left with 0x00 (BCD) or 0x0F (IBM 4690).
                let digits_buf = self.collect_binary_calendar_digits(val, s_val, term)?;
                let digits = digits_buf.as_slice();
                let is_ibm4690 = cal_rep == BinaryCalendarRep::Ibm4690Packed;
                let pad_nibble: u8 = if is_ibm4690 { 0x0F } else { 0x00 };
                // Check explicit nibble capacity and calculate required left-padding nibbles.
                let pad_count = if let Some(req_nibs) = requested_nibbles {
                    if digits.len() > req_nibs {
                        return Err(DFDLError::unparse(dfdl_core::UnparseKind::InvalidCalendarValue,
                            &alloc::format!(
                                "Unparse Error: Binary calendar digit count ({}) exceeds explicit length ({} nibbles)",
                                digits.len(),
                                req_nibs
                            ),
                        ));
                    }
                    req_nibs.saturating_sub(digits.len())
                } else if !digits.len().is_multiple_of(2) {
                    // Byte-align odd digit counts when no explicit nibble width is specified.
                    1
                } else {
                    0
                };
                self.write_calendar_nibbles(pad_count, pad_nibble, digits)
            }
            BinaryCalendarRep::Packed => {
                // Reuse pre-parsed `[positive, negative, unsigned, zero]` sign nibbles (`P4`),
                // falling back to `parse_packed_sign_codes` only on uncompiled/invalid strings.
                let bf_opt = term.binary_format(self.core.schema);
                let (p_nib, _n_nib, _u_nib, z_nib) =
                    if let Some([p, n, u, z]) = bf_opt.and_then(|b| b.packed_sign_nibbles) {
                        (p, n, u, z)
                    } else {
                        let sign_codes = bf_opt.and_then(|b| b.binary_packed_sign_codes.as_deref());
                        dfdl_core::util::parse_packed_sign_codes(sign_codes)?
                            .unwrap_or((0x0C, 0x0D, 0x0F, 0x0C))
                    };
                let mut raw_digits = self.collect_binary_calendar_digits(val, s_val, term)?;
                // Choose zero sign nibble when all digits are '0', otherwise positive sign nibble.
                let sign_nibble = if raw_digits.as_slice().iter().all(|&d| d == 0) {
                    z_nib
                } else {
                    p_nib
                };
                raw_digits.try_push(sign_nibble)?;
                let digits: &[u8] = raw_digits.as_slice();
                // Trim a single redundant leading 0 digit nibble when it makes `digits` fit an
                // explicit nibble length or byte-aligns an odd-nibble implicit/prefixed sequence.
                let digits = if let Some(req_nibs) = requested_nibbles {
                    if digits.len() == req_nibs.saturating_add(1) && digits.first() == Some(&0) {
                        digits.get(1..).unwrap_or(digits)
                    } else {
                        digits
                    }
                } else if digits.len() > 2
                    && digits.first() == Some(&0)
                    && !digits.len().is_multiple_of(2)
                {
                    digits.get(1..).unwrap_or(digits)
                } else {
                    digits
                };
                // Validate packed nibble count against explicit width and left-pad with 0x00 nibbles.
                let pad_count = if let Some(req_nibs) = requested_nibbles {
                    if digits.len() > req_nibs {
                        return Err(DFDLError::unparse(dfdl_core::UnparseKind::InvalidCalendarValue,
                            &alloc::format!(
                                "Unparse Error: Packed calendar nibble count ({}) exceeds explicit length ({} nibbles)",
                                digits.len(),
                                req_nibs
                            ),
                        ));
                    }
                    req_nibs.saturating_sub(digits.len())
                } else if !digits.len().is_multiple_of(2) {
                    // Pad odd implicit packed nibble count to whole bytes.
                    1
                } else {
                    0
                };
                self.write_calendar_nibbles(pad_count, 0x00, digits)
            }
            BinaryCalendarRep::BinarySeconds | BinaryCalendarRep::BinaryMilliseconds => {
                let is_sec = cal_rep == BinaryCalendarRep::BinarySeconds;
                // DFDL §13.11.2 restricts binarySeconds/binaryMilliseconds strictly to xs:dateTime.
                if !matches!(val, DfdlValue::DateTime(_)) {
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidCalendarConfig,
                        &alloc::format!(
                            "Schema Definition Error: {:?} is only allowed for xs:dateTime",
                            cal_rep
                        ),
                    ));
                }
                // Epoch-based representations do not support delimited, endOfParent, or pattern lengths.
                if matches!(
                    eff_len_kind,
                    LengthKind::Delimited | LengthKind::EndOfParent | LengthKind::Pattern
                ) {
                    let lk_name = match eff_len_kind {
                        LengthKind::Delimited => "delimited",
                        LengthKind::EndOfParent => "endOfParent",
                        _ => "pattern",
                    };
                    return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                        &alloc::format!(
                            "Schema Definition Error: lengthKind=\"{}\" is not allowed with binarySeconds/binaryMilliseconds",
                            lk_name
                        ),
                    ));
                }
                // binarySeconds is always 32 bits (4 bytes); binaryMilliseconds is always 64 bits (8 bytes).
                let expected_bits = if is_sec { 32usize } else { 64usize };
                // Validate explicit/prefixed bit length matches fixed 32-bit or 64-bit representation size.
                if let Some(len) = explicit_len_opt {
                    let bits = match term.framing.length_units {
                        LengthUnits::Bits => len,
                        _ => len.saturating_mul(8),
                    };
                    if bits != expected_bits {
                        return Err(DFDLError::from_class(
                            dfdl_core::ErrorClass::Parse(dfdl_core::ParseKind::ValueOutOfRange)
                                .project_to_kind(rt_len_err_kind),
                            &alloc::format!(
                                "{}: {:?} requires exact length of {} bits, got {} bits",
                                rt_len_prefix,
                                cal_rep,
                                expected_bits,
                                bits
                            ),
                        ));
                    }
                }
                let byte_len = if is_sec { 4usize } else { 8usize };
                // P4 / R04: Reuse pre-parsed `binaryCalendarEpoch` and timezone offset from `CalendarPlan`.
                let (epoch_wall_ms, epoch_tz, pre_epoch_off) = match cal_opt
                    .and_then(|c| c.compiled_binary_epoch.as_ref())
                {
                    Some(Ok(compiled)) => (
                        compiled.wall_ms,
                        compiled.tz_suffix.as_ref(),
                        Some(compiled.tz_offset_minutes),
                    ),
                    Some(Err(def_err)) => {
                        return Err(def_err.to_dfdl_error());
                    }
                    None => {
                        let epoch_str = cal_opt
                            .and_then(|c| c.binary_epoch.as_deref())
                            .unwrap_or("1970-01-01T00:00:00+00:00");
                        let (w, tz) =
                            dfdl_kernel::shared::calendar::parse_xs_date_time_wall_ms(epoch_str)
                                .map_err(|e| {
                                    DFDLError::sde(
                                        dfdl_core::SdeKind::InvalidCalendarConfig,
                                        e.message.as_str(),
                                    )
                                })?;
                        (w, tz, None)
                    }
                };
                // Convert optional epoch timezone suffix to signed minutes east of UTC.
                let epoch_off = match pre_epoch_off {
                    Some(Some(mins)) => mins,
                    Some(None) => 0,
                    None if epoch_tz.is_empty() => 0,
                    None => {
                        dfdl_kernel::shared::calendar::parse_tz_offset_minutes(epoch_tz).ok_or_else(
                            || {
                                DFDLError::sde(dfdl_core::SdeKind::InvalidCalendarConfig,
                                    &alloc::format!(
                                        "Schema Definition Error: Invalid binaryCalendarEpoch timezone '{}'",
                                        epoch_tz
                                    ),
                                )
                            },
                        )?
                    }
                };
                // Parse runtime xs:dateTime wall-clock milliseconds and optional timezone offset.
                let trimmed_val = s_val.trim();
                let (val_wall_ms, val_tz) =
                    dfdl_kernel::shared::calendar::parse_xs_date_time_wall_ms(trimmed_val)
                        .map_err(|e| {
                            DFDLError::unparse(
                                dfdl_core::UnparseKind::InvalidCalendarValue,
                                e.message.as_str(),
                            )
                        })?;
                // Convert optional runtime timezone suffix to signed minutes east of UTC.
                // When the runtime value is unzoned, resolve its offset from effective
                // `dfdl:calendarTimeZone` at the value's civil date/time (honoring DST, `R05`),
                // falling back to `epoch_off` when empty/unset (`AUD-H10`).
                let (val_off, val_has_explicit_tz) = if val_tz.is_empty() {
                    let civil_dt =
                        dfdl_kernel::shared::calendar::parse_xsd_datetime_str(trimmed_val, true)
                            .map_or(
                                dfdl_kernel::shared::calendar::CivilDateTime {
                                    year: 1970,
                                    month: 1,
                                    day: 1,
                                    hour: 0,
                                    minute: 0,
                                    second: 0,
                                },
                                |dt| dfdl_kernel::shared::calendar::CivilDateTime {
                                    year: dt.date.year,
                                    month: dt.date.month,
                                    day: dt.date.day,
                                    hour: dt.time.hour,
                                    minute: dt.time.minute,
                                    second: dt.time.second,
                                },
                            );
                    let observe_dst = cal_opt.is_none_or(|c| c.observe_dst);
                    if !self.core.fused_telemetry.force_general_exec
                        && !term
                            .framing
                            .dynamic_props
                            .contains(dfdl_sir::semantic::DynamicPropertyKey::CalendarTimeZone)
                    {
                        if let Some(cal) = cal_opt {
                            if let Some(ref err) = cal.static_locale_tz_error {
                                return Err(err.to_dfdl_error());
                            }
                            match cal.compiled_time_zone {
                                dfdl_sir::semantic::CompiledTimeZone::None => (epoch_off, false),
                                dfdl_sir::semantic::CompiledTimeZone::Utc => (0, true),
                                dfdl_sir::semantic::CompiledTimeZone::FixedOffsetMinutes(off) => {
                                    (off, true)
                                }
                                dfdl_sir::semantic::CompiledTimeZone::Iana(_) => {
                                    let Some(off) =
                                        dfdl_kernel::shared::calendar::effective_tz_offset_minutes_compiled(
                                            cal.compiled_time_zone,
                                            civil_dt,
                                            observe_dst,
                                            false,
                                        )
                                    else {
                                        return Err(DFDLError::sde(
                                            dfdl_core::SdeKind::InvalidCalendarConfig,
                                            &alloc::format!(
                                                "Schema Definition Error: Invalid calendarTimeZone '{}'",
                                                cal.time_zone.as_deref().unwrap_or("")
                                            ),
                                        ));
                                    };
                                    (off, true)
                                }
                            }
                        } else {
                            (epoch_off, false)
                        }
                    } else {
                        let cal_tz = self.eval_calendar_prop_opt(
                            term,
                            dfdl_sir::semantic::DynamicPropertyKey::CalendarTimeZone,
                            cal_opt.and_then(|c| c.time_zone_raw.as_deref()),
                        )?;
                        match cal_tz.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                            Some("UTC") | Some("GMT") | Some("Z") => (0, true),
                            Some(tz_str) => {
                                let Some(off) =
                                    dfdl_kernel::shared::calendar::effective_tz_offset_minutes_at_hms(
                                        tz_str,
                                        civil_dt,
                                        observe_dst,
                                        false,
                                    )
                                else {
                                    return Err(DFDLError::sde(
                                        dfdl_core::SdeKind::InvalidCalendarConfig,
                                        &alloc::format!(
                                            "Schema Definition Error: Invalid calendarTimeZone '{}'",
                                            tz_str
                                        ),
                                    ));
                                };
                                (off, true)
                            }
                            None => (epoch_off, false),
                        }
                    }
                } else {
                    let off = dfdl_kernel::shared::calendar::parse_tz_offset_minutes(val_tz)
                        .ok_or_else(|| {
                            DFDLError::unparse(
                                dfdl_core::UnparseKind::InvalidCalendarValue,
                                &alloc::format!(
                                    "Unparse Error: Invalid timezone '{}' in binary calendar value",
                                    val_tz
                                ),
                            )
                        })?;
                    (off, true)
                };
                // Normalize both epoch and value to UTC milliseconds unless both are unzoned with
                // identical effective offsets or carry the exact same timezone token.
                let same_tz = (!epoch_tz.is_empty() && epoch_tz == val_tz)
                    || (epoch_tz.is_empty() && !val_has_explicit_tz && epoch_off == val_off);
                let epoch_utc_ms = if same_tz {
                    epoch_wall_ms
                } else {
                    // Subtract `offset_minutes * 60_000` to shift local wall time back to UTC.
                    epoch_wall_ms
                        .checked_sub(i64::from(epoch_off).saturating_mul(60_000))
                        .ok_or_else(|| {
                            DFDLError::unparse_static(
                                dfdl_core::UnparseKind::InvalidCalendarValue,
                                "Unparse Error: binary calendar epoch timestamp overflow",
                            )
                        })?
                };
                let val_utc_ms = if same_tz {
                    val_wall_ms
                } else {
                    // Shift runtime wall-clock timestamp back to UTC milliseconds.
                    val_wall_ms
                        .checked_sub(i64::from(val_off).saturating_mul(60_000))
                        .ok_or_else(|| {
                            DFDLError::unparse_static(
                                dfdl_core::UnparseKind::InvalidCalendarValue,
                                "Unparse Error: binary calendar timestamp overflow",
                            )
                        })?
                };
                // Subtract epoch UTC ms from value UTC ms with overflow protection.
                let diff_ms = val_utc_ms.checked_sub(epoch_utc_ms).ok_or_else(|| {
                    DFDLError::unparse_static(
                        dfdl_core::UnparseKind::InvalidCalendarValue,
                        "Unparse Error: binary calendar difference exceeds 64-bit range",
                    )
                })?;
                // Convert millisecond delta to truncated-toward-zero seconds for 32-bit `binarySeconds`
                // (`AUD-H10`, matching Daffodil / parser millisecond scaling).
                let raw_val = if is_sec {
                    let secs = diff_ms / 1000;
                    if i32::try_from(secs).is_err() {
                        return Err(DFDLError::unparse(dfdl_core::UnparseKind::ValueOutOfRange,
                            &alloc::format!(
                                "Unparse Error: binarySeconds value {} overflows signed 32-bit integer range",
                                secs
                            ),
                        ));
                    }
                    secs
                } else {
                    diff_ms
                };
                // Serialize 4-byte or 8-byte signed integer in the element's effective byte order.
                let eff_bo = self.eff_byte_order(term);
                let is_be = eff_bo == ByteOrder::BigEndian;
                let mut stack_buf = [0u8; 8];
                let out_len = byte_len.min(8);
                if is_be {
                    // Big-endian: take the low `out_len` bytes from the end of `to_be_bytes()`.
                    let bytes = raw_val.to_be_bytes();
                    let src_start = 8usize.saturating_sub(out_len);
                    if let (Some(dst), Some(src)) =
                        (stack_buf.get_mut(..out_len), bytes.get(src_start..))
                    {
                        dst.copy_from_slice(src);
                    }
                } else {
                    // Little-endian: take the first `out_len` bytes from `to_le_bytes()`.
                    let bytes = raw_val.to_le_bytes();
                    if let (Some(dst), Some(src)) =
                        (stack_buf.get_mut(..out_len), bytes.get(..out_len))
                    {
                        dst.copy_from_slice(src);
                    }
                }
                // Use bulk `write_bytes` fast-path when writer is byte-aligned; otherwise emit bit-by-bit.
                if let Some(slice) = stack_buf.get(..out_len) {
                    if self.writer.is_byte_aligned() {
                        self.writer.write_bytes(slice)?;
                    } else {
                        for &byte in slice {
                            self.writer.write_bits(byte as u64, 8)?;
                        }
                    }
                }
                Ok(())
            }
        }
    }
}
