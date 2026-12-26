//! Compact, lossless binary calendar value representations (`CalendarDate`, `CalendarTime`,
//! `CalendarDateTime`) with zero-allocation stack formatting via `IsoStackBuf`.
//!
//! # Architecture Role
//!
//! This module replaces heap-allocated `String` storage inside `crate::DfdlValue`
//! for `xs:date`, `xs:time`, and `xs:dateTime` infoset items. During binary and text DFDL
//! parsing (e.g. BCD calendars or canonical ISO-8601 inputs such as `HH:mm:ss`), values that
//! conform to canonical XML Schema lexical form are stored inline as compact `Copy` structs
//! (`BinaryDate`, `BinaryTime`, `BinaryDateTime`), avoiding per-element heap allocations.
//!
//! # Key Invariants
//!
//! - **Lossless round-trip guarantee**: Every `Binary*` variant produced by `parse_or_raw`
//!   verifies that formatting back into `IsoStackBuf` yields the exact original `&str`
//!   byte-for-byte. Inputs with non-canonical spellings, whitespace, `-0000`, invalid ranges,
//!   or more than 9 fractional second digits fall back to `Raw(Box<str>)`.
//! - **Lexical timezone fidelity**: `CalendarTz` preserves the lexical distinction between
//!   no timezone, `"Z"`, `"-00:00"`, and `"+00:00"` while exposing unified minute offsets.
//! - **Layout budget**: Compile-time assertions lock struct sizes (`8`, `12`, and `16` bytes)
//!   so `DfdlValue` stays within its 32-byte inline size budget.
//! - **Consistent `Eq` / `Ord` / `Hash`**: Trait implementations compare and hash canonical
//!   formatted strings whenever `Raw` values are involved so `a == b` implies `hash(a) == hash(b)`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (DFDL Infoset Element Information Item simple values)
//! - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Simple types: `xs:date`, `xs:time`, `xs:dateTime`)
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar properties for text and binary representations)
//! - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) (Binary calendar representation)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Calendar lexical spaces and timezone grammar)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Timezone-preserving lexical comparison model)

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;
use core::cmp::Ordering;
use core::fmt;
use core::hash::{Hash, Hasher};

/// Sentinel encoding in `CalendarTz` indicating that no timezone suffix is attached.
///
/// Uses `i16::MIN` (`-32768`), which cannot collide with valid XSD offsets in `-840..=840`.
pub const TZ_NONE_SENTINEL: i16 = i16::MIN;

/// Sentinel encoding in `CalendarTz` for the canonical UTC `"Z"` suffix.
///
/// Kept distinct from `"+00:00"` (`0`) and `"-00:00"` (`TZ_NEG_ZERO_SENTINEL`) so lexical
/// serialization reproduces `"Z"` verbatim.
const TZ_UTC_Z_SENTINEL: i16 = i16::MIN + 1;

/// Sentinel encoding in `CalendarTz` for the negative-zero `"-00:00"` timezone suffix.
///
/// Required because signed `0` already represents `"+00:00"`, whereas XML Schema treats
/// `"-00:00"` and `"+00:00"` as lexically distinct spellings.
const TZ_NEG_ZERO_SENTINEL: i16 = i16::MIN + 2;

/// Compact 2-byte representation of an optional XSD timezone suffix.
///
/// Encodes absent timezone, `"Z"`, `"-00:00"`, or signed minute offsets in `-840..=840`
/// (corresponding to `-14:00..=+14:00` inclusive) inside a single `i16` using negative
/// sentinel values near `i16::MIN`.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Timezones in date/time lexical forms)
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar timezone representation)
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CalendarTz(i16);

impl CalendarTz {
    /// Returns the raw underlying `i16` sentinel or signed minute offset for ABI serialization.
    #[inline]
    #[must_use]
    pub const fn raw_i16(self) -> i16 {
        self.0
    }
    /// Constructs a `CalendarTz` representing the absence of a timezone suffix.
    ///
    /// # Returns
    ///
    /// A `CalendarTz` whose `is_none()` returns `true` and `as_minutes()` returns `None`.
    #[inline]
    #[must_use]
    pub const fn none() -> Self {
        Self(TZ_NONE_SENTINEL)
    }

    /// Constructs a `CalendarTz` representing the canonical UTC `"Z"` suffix.
    ///
    /// # Returns
    ///
    /// A `CalendarTz` that formats as `"Z"` and reports `Some(0)` from `as_minutes()`.
    #[inline]
    #[must_use]
    pub const fn utc_z() -> Self {
        Self(TZ_UTC_Z_SENTINEL)
    }

    /// Constructs a `CalendarTz` representing the `"-00:00"` timezone suffix.
    ///
    /// Preserved separately from `from_offset_minutes(0)` (`"+00:00"`) for lossless round-trips.
    ///
    /// # Returns
    ///
    /// A `CalendarTz` that formats as `"-00:00"` and reports `Some(0)` from `as_minutes()`.
    #[inline]
    #[must_use]
    pub const fn neg_zero() -> Self {
        Self(TZ_NEG_ZERO_SENTINEL)
    }

    /// Constructs a `CalendarTz` from a signed UTC offset in minutes.
    ///
    /// # Arguments
    ///
    /// - `mins`: Signed offset in whole minutes; valid XSD range is `-840..=840` (`-14:00..=+14:00`).
    ///   An offset of `0` produces `"+00:00"` when formatted.
    ///
    /// # Returns
    ///
    /// `Some(CalendarTz)` when `mins` is within `-840..=840`, or `None` if out of range.
    ///
    /// # Normative References
    ///
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Bounded timezone range `+/-14:00`)
    #[inline]
    #[must_use]
    pub const fn from_offset_minutes(mins: i16) -> Option<Self> {
        // Guard against out-of-range offsets and sentinel overlap near `i16::MIN`.
        if mins >= -840 && mins <= 840 {
            Some(Self(mins))
        } else {
            None
        }
    }

    /// Checks whether this value carries no timezone suffix.
    ///
    /// # Returns
    ///
    /// `true` when constructed via `CalendarTz::none()` or parsed from `""`; `false` otherwise.
    #[inline]
    #[must_use]
    pub const fn is_none(self) -> bool {
        self.0 == TZ_NONE_SENTINEL
    }

    /// Extracts the timezone offset in signed minutes, collapsing zero-offset spellings.
    ///
    /// # Returns
    ///
    /// - `None` when no timezone suffix is attached (`is_none()` is `true`).
    /// - `Some(0)` for `"Z"`, `"-00:00"`, and `"+00:00"`.
    /// - `Some(m)` in `-840..=840` for explicit `[+-]HH:MM` offsets.
    #[inline]
    #[must_use]
    pub const fn as_minutes(self) -> Option<i16> {
        match self.0 {
            TZ_NONE_SENTINEL => None,
            TZ_UTC_Z_SENTINEL | TZ_NEG_ZERO_SENTINEL => Some(0),
            m => Some(m),
        }
    }

    /// Parses an exact canonical XSD timezone suffix string.
    ///
    /// Accepts `""` (no timezone), `"Z"`, `"-00:00"`, or 6-byte `"[+-]HH:MM"` where
    /// `00 <= HH <= 14`, `00 <= MM <= 59`, and `HH == 14` requires `MM == 00`.
    ///
    /// # Arguments
    ///
    /// - `tz`: Slice containing only the candidate timezone suffix (no surrounding whitespace).
    ///
    /// # Returns
    ///
    /// `Some(CalendarTz)` for valid canonical suffixes, or `None` for malformed or
    /// out-of-range suffixes (such as `"+14:01"`, `"+25:00"`, or `"GMT"`).
    ///
    /// # Normative References
    ///
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Timezone lexical grammar)
    #[must_use]
    pub fn parse_suffix(tz: &str) -> Option<Self> {
        // Fast paths for the three non-offset or special-cased lexical forms.
        if tz.is_empty() {
            return Some(Self::none());
        }
        if tz == "Z" {
            return Some(Self::utc_z());
        }
        if tz == "-00:00" {
            return Some(Self::neg_zero());
        }
        // Remaining valid forms must be exact 6-byte `[+-]HH:MM` ASCII sequences.
        let [sign_b, h0, h1, b':', m0, m1] = *tz.as_bytes() else {
            return None;
        };
        let hh = parse_2ascii(h0, h1)?;
        let mm = parse_2ascii(m0, m1)?;
        // XSD bounds timezone magnitude to `14:00` inclusive and minutes to `00..=59`.
        if hh > 14 || mm > 59 || (hh == 14 && mm != 0) {
            return None;
        }
        // Convert hours and minutes to total signed minutes using saturating/checked math.
        let abs_total = i16::from(hh)
            .saturating_mul(60)
            .saturating_add(i16::from(mm));
        let total = match sign_b {
            b'+' => abs_total,
            b'-' => abs_total.checked_neg()?,
            _ => return None,
        };
        Self::from_offset_minutes(total)
    }

    /// Appends the canonical lexical representation of this timezone into `buf`.
    ///
    /// Writes nothing for `TZ_NONE_SENTINEL`, `"Z"` for `TZ_UTC_Z_SENTINEL`, `"-00:00"` for
    /// `TZ_NEG_ZERO_SENTINEL`, and `[+-]HH:MM` for signed minute offsets.
    ///
    /// # Arguments
    ///
    /// - `buf`: Destination stack buffer positioned immediately after the date/time core.
    #[inline]
    fn write_to(self, buf: &mut IsoStackBuf) {
        match self.0 {
            TZ_NONE_SENTINEL => {}
            TZ_UTC_Z_SENTINEL => buf.push_byte(b'Z'),
            TZ_NEG_ZERO_SENTINEL => buf.push_bytes(b"-00:00"),
            mins => {
                // Non-negative zero formats as `+00:00`; negative offsets prefix `-`.
                let sign = if mins < 0 { b'-' } else { b'+' };
                let abs = mins.unsigned_abs();
                let hh = (abs / 60) as u8;
                let mm = (abs % 60) as u8;
                buf.push_byte(sign);
                buf.push_2d(hh);
                buf.push_byte(b':');
                buf.push_2d(mm);
            }
        }
    }
}

/// Compact 8-byte `Copy` representation of an XSD `xs:date` value.
///
/// Fields are ordered from largest alignment (`i32`, `i16`, `u8`, `u8`) to eliminate internal
/// padding and satisfy the compile-time `size_of::<BinaryDate>() == 8` invariant.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (`xs:date` simple type)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`date` lexical format)
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BinaryDate {
    /// Proleptic year (`-i32::MAX..=i32::MAX`; negative values emit `-YYYY` with at least 4 digits).
    pub year: i32,
    /// Optional XSD timezone suffix (`None`, `"Z"`, `"-00:00"`, or `[+-]HH:MM`).
    pub tz: CalendarTz,
    /// 1-based calendar month (`1..=12`).
    pub month: u8,
    /// 1-based calendar day of month (`1..=31`).
    pub day: u8,
}

impl BinaryDate {
    /// Constructs a timezone-less `BinaryDate` from calendar components.
    ///
    /// # Arguments
    ///
    /// - `year`: Proleptic year (`-i32::MAX..=i32::MAX`).
    /// - `month`: 1-based calendar month (`1..=12`).
    /// - `day`: 1-based calendar day (`1..=31`).
    ///
    /// # Returns
    ///
    /// `BinaryDate` with `tz = CalendarTz::none()`.
    #[inline]
    #[must_use]
    pub const fn from_ymd(year: i32, month: u8, day: u8) -> Self {
        Self {
            year,
            tz: CalendarTz::none(),
            month,
            day,
        }
    }
}

/// Compact 12-byte `Copy` representation of an XSD `xs:time` value.
///
/// Preserves exact fractional second digit count (`frac_digits` in `0..=9`) alongside
/// nanosecond precision so trailing zeros (e.g. `".100"`) round-trip identically. Field
/// layout eliminates padding to satisfy `size_of::<BinaryTime>() == 12`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (`xs:time` simple type)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`time` lexical format)
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BinaryTime {
    /// Fractional seconds scaled to nanoseconds (`0..1_000_000_000`), formatted to `frac_digits`.
    pub nanos: u32,
    /// Optional XSD timezone suffix (`None`, `"Z"`, `"-00:00"`, or `[+-]HH:MM`).
    pub tz: CalendarTz,
    /// Hour of day (`0..=24`; `24` is valid only when `minute`, `second`, and `nanos` are all `0`).
    pub hour: u8,
    /// Minute of hour (`0..=59`).
    pub minute: u8,
    /// Second of minute (`0..=59`).
    pub second: u8,
    /// Number of fractional second digits to emit (`0..=9`; `0` omits the `'.'` separator).
    pub frac_digits: u8,
}

impl BinaryTime {
    /// Constructs a timezone-less, whole-second `BinaryTime` from clock components.
    ///
    /// # Arguments
    ///
    /// - `hour`: Hour of day (`0..=24`; `24` requires `minute == 0 && second == 0`).
    /// - `minute`: Minute of hour (`0..=59`).
    /// - `second`: Second of minute (`0..=59`).
    ///
    /// # Returns
    ///
    /// `BinaryTime` with `nanos = 0`, `frac_digits = 0`, and `tz = CalendarTz::none()`.
    #[inline]
    #[must_use]
    pub const fn from_hms(hour: u8, minute: u8, second: u8) -> Self {
        Self {
            nanos: 0,
            tz: CalendarTz::none(),
            hour,
            minute,
            second,
            frac_digits: 0,
        }
    }
}

/// Compact 16-byte `Copy` representation of an XSD `xs:dateTime` value.
///
/// Combines `BinaryDate` and `BinaryTime` fields in alignment-packed order (`4 + 4 + 2 + 6*1`)
/// to satisfy `size_of::<BinaryDateTime>() == 16` with zero padding bytes.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (`xs:dateTime` simple type)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`dateTime` lexical format)
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BinaryDateTime {
    /// Proleptic year (`-i32::MAX..=i32::MAX`; negative values emit `-YYYY` with at least 4 digits).
    pub year: i32,
    /// Fractional seconds scaled to nanoseconds (`0..1_000_000_000`), formatted to `frac_digits`.
    pub nanos: u32,
    /// Optional XSD timezone suffix (`None`, `"Z"`, `"-00:00"`, or `[+-]HH:MM`).
    pub tz: CalendarTz,
    /// 1-based calendar month (`1..=12`).
    pub month: u8,
    /// 1-based calendar day of month (`1..=31`).
    pub day: u8,
    /// Hour of day (`0..=24`; `24` requires zero minute, second, and fractional seconds).
    pub hour: u8,
    /// Minute of hour (`0..=59`).
    pub minute: u8,
    /// Second of minute (`0..=59`).
    pub second: u8,
    /// Number of fractional second digits to emit (`0..=9`; `0` omits the `'.'` separator).
    pub frac_digits: u8,
}

impl BinaryDateTime {
    /// Constructs a timezone-less, whole-second `BinaryDateTime` from calendar and clock components.
    ///
    /// # Arguments
    ///
    /// - `year`: Proleptic year (`-i32::MAX..=i32::MAX`).
    /// - `month`: 1-based calendar month (`1..=12`).
    /// - `day`: 1-based calendar day (`1..=31`).
    /// - `hour`: Hour of day (`0..=24`).
    /// - `minute`: Minute of hour (`0..=59`).
    /// - `second`: Second of minute (`0..=59`).
    ///
    /// # Returns
    ///
    /// `BinaryDateTime` with `nanos = 0`, `frac_digits = 0`, and `tz = CalendarTz::none()`.
    #[inline]
    #[must_use]
    pub const fn from_ymdhms(
        year: i32,
        month: u8,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
    ) -> Self {
        Self {
            year,
            nanos: 0,
            tz: CalendarTz::none(),
            month,
            day,
            hour,
            minute,
            second,
            frac_digits: 0,
        }
    }
}

/// Stack-allocated ASCII/UTF-8 formatting buffer (`48` bytes) for zero-allocation `&str`
/// serialization of `BinaryDate`, `BinaryTime`, and `BinaryDateTime`.
///
/// The 48-byte capacity exceeds the longest possible canonical `BinaryDateTime` output:
/// `"-2147483647-12-31T23:59:59.999999999-14:00"` (`42` bytes), ensuring formatting never
/// truncates valid binary calendar values.
#[derive(Clone, Copy)]
pub struct IsoStackBuf {
    /// Fixed-size inline byte storage for formatted ASCII date/time characters.
    buf: [u8; 48],
    /// Number of initialized ASCII bytes currently written into `buf` (`0..=48`).
    len: u8,
}

impl Default for IsoStackBuf {
    /// Returns an empty `IsoStackBuf` initialized with `len = 0`.
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl IsoStackBuf {
    /// Creates an empty stack buffer ready to receive formatted ISO-8601 output.
    ///
    /// # Returns
    ///
    /// An `IsoStackBuf` with zeroed backing bytes and `len == 0`.
    #[inline]
    #[must_use]
    pub const fn new() -> Self {
        Self {
            buf: [0u8; 48],
            len: 0,
        }
    }

    /// Borrows the currently formatted ASCII/UTF-8 slice without heap allocation.
    ///
    /// # Returns
    ///
    /// `&str` covering `buf[..len]`, or `""` if `len` were out of bounds (unreachable via
    /// internal `push_*` helpers).
    #[inline]
    #[must_use]
    pub fn as_str(&self) -> &str {
        let slice = self.buf.get(..usize::from(self.len)).unwrap_or(&[]);
        // Every helper only pushes ASCII bytes (`0x2B..=0x5A`).
        core::str::from_utf8(slice).unwrap_or("")
    }

    /// Resets the buffer write cursor to zero so the stack buffer can be reused.
    #[inline]
    fn clear(&mut self) {
        self.len = 0;
    }

    /// Appends a single ASCII byte to `buf` if capacity remains.
    ///
    /// # Arguments
    ///
    /// - `b`: ASCII byte to write at index `self.len`.
    #[inline]
    fn push_byte(&mut self, b: u8) {
        let idx = usize::from(self.len);
        // Bounds-checked write avoids panics and silently drops excess bytes beyond 48.
        if let Some(slot) = self.buf.get_mut(idx) {
            *slot = b;
            self.len = self.len.saturating_add(1);
        }
    }

    /// Appends a slice of ASCII bytes sequentially into `buf`.
    ///
    /// # Arguments
    ///
    /// - `bytes`: Slice of ASCII bytes to copy into the remaining buffer capacity.
    #[inline]
    fn push_bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.push_byte(b);
        }
    }

    /// Formats a two-digit decimal value (`0..=99`) with leading-zero padding.
    ///
    /// # Arguments
    ///
    /// - `val`: Two-digit integer component (month, day, hour, minute, second, or tz field).
    #[inline]
    fn push_2d(&mut self, val: u8) {
        // Mask modulo 100 so even out-of-range public `Binary*` fields emit only ASCII digits.
        let v = val % 100;
        self.push_byte(b'0'.saturating_add(v / 10));
        self.push_byte(b'0'.saturating_add(v % 10));
    }

    /// Formats a proleptic year into `buf` using XML Schema canonical rules.
    ///
    /// Negative years emit a leading `'-'`. Years with magnitude under `10_000` are
    /// zero-padded to exactly 4 digits (`0000`..`9999`), while 5+ digit years emit their
    /// minimal unpadded decimal digits.
    ///
    /// # Arguments
    ///
    /// - `year`: Signed proleptic year (`i32::MIN..=i32::MAX`, though `parse_binary_date_core`
    ///   restricts parsed binary years to `-i32::MAX..=i32::MAX`).
    ///
    /// # Normative References
    ///
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Four-digit minimum year representation)
    fn push_year(&mut self, year: i32) {
        if year < 0 {
            self.push_byte(b'-');
        }
        let abs = year.unsigned_abs();
        // `u32::MAX` has 10 decimal digits; prefill with `'0'` for minimum-4-digit padding.
        let mut tmp = [b'0'; 10];
        let mut pos = 10usize;
        let mut n = abs;
        // Extract digits from least significant to most significant.
        while n > 0 && pos > 0 {
            pos = pos.saturating_sub(1);
            if let Some(slot) = tmp.get_mut(pos) {
                *slot = b'0'.saturating_add((n % 10) as u8);
            }
            n /= 10;
        }
        // Index 6 leaves 4 trailing bytes (`6..10`) so years `< 1000` (including `0`) pad to 4 digits.
        let min_start = 6usize;
        let start = pos.min(min_start);
        if let Some(digits) = tmp.get(start..) {
            self.push_bytes(digits);
        }
    }

    /// Formats fractional seconds from `nanos` truncated/formatted to `frac_digits` places.
    ///
    /// Emits `'.'` followed by `frac_digits` ASCII digits when `frac_digits` is in `1..=9`,
    /// preserving original trailing zeros. Does nothing when `frac_digits == 0` or `> 9`.
    ///
    /// # Arguments
    ///
    /// - `nanos`: Fractional seconds in nanoseconds (`0..1_000_000_000`).
    /// - `frac_digits`: Exact count of fractional digits to output (`0..=9`).
    fn push_frac(&mut self, nanos: u32, frac_digits: u8) {
        let digits = usize::from(frac_digits);
        // Zero digits omits the decimal point; `> 9` exceeds nanosecond representation.
        if digits == 0 || digits > 9 {
            return;
        }
        self.push_byte(b'.');
        // Decompose nanoseconds into 9 fixed decimal places, then slice the requested prefix.
        let mut tmp = [b'0'; 9];
        let mut n = nanos;
        for slot in tmp.iter_mut().rev() {
            *slot = b'0'.saturating_add((n % 10) as u8);
            n /= 10;
        }
        if let Some(sub) = tmp.get(..digits) {
            self.push_bytes(sub);
        }
    }
}

impl BinaryDate {
    /// Formats this `BinaryDate` as an ISO-8601 `xs:date` string inside `buf`.
    ///
    /// Clears `buf` first and writes `[-]YYYY+-MM-DD[Z|[+-]HH:MM]`.
    ///
    /// # Arguments
    ///
    /// - `buf`: Caller-owned stack buffer reused to avoid heap allocation.
    ///
    /// # Returns
    ///
    /// Borrowed `&str` slice backed by `buf`.
    #[inline]
    pub fn write_to(self, buf: &mut IsoStackBuf) -> &str {
        buf.clear();
        buf.push_year(self.year);
        buf.push_byte(b'-');
        buf.push_2d(self.month);
        buf.push_byte(b'-');
        buf.push_2d(self.day);
        self.tz.write_to(buf);
        buf.as_str()
    }
}

impl BinaryTime {
    /// Formats this `BinaryTime` as an ISO-8601 `xs:time` string inside `buf`.
    ///
    /// Clears `buf` first and writes `HH:MM:SS[.fff][Z|[+-]HH:MM]`.
    ///
    /// # Arguments
    ///
    /// - `buf`: Caller-owned stack buffer reused to avoid heap allocation.
    ///
    /// # Returns
    ///
    /// Borrowed `&str` slice backed by `buf`.
    #[inline]
    pub fn write_to(self, buf: &mut IsoStackBuf) -> &str {
        buf.clear();
        buf.push_2d(self.hour);
        buf.push_byte(b':');
        buf.push_2d(self.minute);
        buf.push_byte(b':');
        buf.push_2d(self.second);
        buf.push_frac(self.nanos, self.frac_digits);
        self.tz.write_to(buf);
        buf.as_str()
    }
}

impl BinaryDateTime {
    /// Formats this `BinaryDateTime` as an ISO-8601 `xs:dateTime` string inside `buf`.
    ///
    /// Clears `buf` first and writes `[-]YYYY+-MM-DDTHH:MM:SS[.fff][Z|[+-]HH:MM]`.
    ///
    /// # Arguments
    ///
    /// - `buf`: Caller-owned stack buffer reused to avoid heap allocation.
    ///
    /// # Returns
    ///
    /// Borrowed `&str` slice backed by `buf`.
    #[inline]
    pub fn write_to(self, buf: &mut IsoStackBuf) -> &str {
        buf.clear();
        buf.push_year(self.year);
        buf.push_byte(b'-');
        buf.push_2d(self.month);
        buf.push_byte(b'-');
        buf.push_2d(self.day);
        buf.push_byte(b'T');
        buf.push_2d(self.hour);
        buf.push_byte(b':');
        buf.push_2d(self.minute);
        buf.push_byte(b':');
        buf.push_2d(self.second);
        buf.push_frac(self.nanos, self.frac_digits);
        self.tz.write_to(buf);
        buf.as_str()
    }
}

/// Lossless compact representation of an XSD `xs:date` infoset value.
///
/// Stores canonical dates inline in `Binary(BinaryDate)` with zero heap allocations, while
/// falling back to `Raw(Box<str>)` for non-canonical, empty, or out-of-range inputs.
///
/// # Normative References
///
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (DFDL Infoset Element Information Item simple values)
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (`xs:date` type)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`date` datatype)
#[derive(Clone, Debug)]
pub enum CalendarDate {
    /// Compact 8-byte binary representation requiring zero heap allocations.
    Binary(BinaryDate),
    /// Lossless lexical fallback for malformed, empty, or out-of-range inputs (e.g. years beyond `i32::MAX`).
    Raw(Box<str>),
}

/// Lossless compact representation of an XSD `xs:time` infoset value.
///
/// Stores canonical times with up to 9 fractional digits inline in `Binary(BinaryTime)`,
/// falling back to `Raw(Box<str>)` for `> 9` fractional digits or non-canonical spellings.
///
/// # Normative References
///
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (DFDL Infoset Element Information Item simple values)
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (`xs:time` type)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`time` datatype)
#[derive(Clone, Debug)]
pub enum CalendarTime {
    /// Compact 12-byte binary representation requiring zero heap allocations.
    Binary(BinaryTime),
    /// Lossless lexical fallback for more than 9 fractional digits or non-canonical spellings.
    Raw(Box<str>),
}

/// Lossless compact representation of an XSD `xs:dateTime` infoset value.
///
/// Stores canonical date-times inline in `Binary(BinaryDateTime)`, falling back to
/// `Raw(Box<str>)` for more than 9 fractional digits, out-of-range years, or non-canonical forms.
///
/// # Normative References
///
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (DFDL Infoset Element Information Item simple values)
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (`xs:dateTime` type)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`dateTime` datatype)
#[derive(Clone, Debug)]
pub enum CalendarDateTime {
    /// Compact 16-byte binary representation requiring zero heap allocations.
    Binary(BinaryDateTime),
    /// Lossless lexical fallback for more than 9 fractional digits, out-of-range years, or non-canonical spellings.
    Raw(Box<str>),
}

impl CalendarDate {
    /// Constructs a timezone-less binary `xs:date` without heap allocation.
    ///
    /// # Arguments
    ///
    /// - `year`: Proleptic year (`-i32::MAX..=i32::MAX`).
    /// - `month`: 1-based calendar month (`1..=12`).
    /// - `day`: 1-based calendar day (`1..=31`).
    ///
    /// # Returns
    ///
    /// `CalendarDate::Binary` with `tz = CalendarTz::none()`.
    #[inline]
    #[must_use]
    pub const fn from_ymd(year: i32, month: u8, day: u8) -> Self {
        Self::Binary(BinaryDate::from_ymd(year, month, day))
    }

    /// Fallibly allocates a boxed `str` copy for `Raw` calendar fallback values.
    #[inline]
    fn try_box_str(s: &str) -> dfdl_types::error::DFDLResult<Box<str>> {
        let mut out = String::new();
        out.try_reserve(s.len()).map_err(|_| {
            dfdl_types::error::DFDLError::new_static(
                dfdl_types::error::DFDLErrorKind::ImplementationLimit,
                "Out of memory storing raw calendar value",
            )
        })?;
        out.push_str(s);
        Ok(out.into_boxed_str())
    }

    /// Fallibly parses a lexical `xs:date` into `Binary` (zero heap allocation) or `Raw`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if allocating the `Raw` fallback string fails.
    pub fn try_parse_or_raw(s: &str) -> dfdl_types::error::DFDLResult<Self> {
        match parse_binary_date(s) {
            Some(b) => Ok(Self::Binary(b)),
            None => Ok(Self::Raw(Self::try_box_str(s)?)),
        }
    }

    /// Parses a lexical `xs:date` into `Binary` (zero heap allocation) or preserves `s` in `Raw`.
    ///
    /// Only inputs whose round-trip formatting matches `s` byte-for-byte are stored as `Binary`.
    /// Callers requiring explicit OOM propagation should prefer [`Self::try_parse_or_raw`].
    ///
    /// # Arguments
    ///
    /// - `s`: Input date string slice (canonical or arbitrary raw text).
    ///
    /// # Returns
    ///
    /// `CalendarDate::Binary` when `s` is canonical and within binary bounds; otherwise `CalendarDate::Raw`.
    #[must_use]
    pub fn parse_or_raw(s: &str) -> Self {
        match parse_binary_date(s) {
            Some(b) => Self::Binary(b),
            None => Self::Raw(Box::from(s)),
        }
    }

    /// Extracts the underlying `BinaryDate` when stored in compact binary form.
    ///
    /// # Returns
    ///
    /// `Some(BinaryDate)` for `Self::Binary`, or `None` for `Self::Raw`.
    #[inline]
    #[must_use]
    pub const fn as_binary(&self) -> Option<BinaryDate> {
        match self {
            Self::Binary(b) => Some(*b),
            Self::Raw(_) => None,
        }
    }

    /// Borrows the canonical lexical string using caller-provided stack buffer `buf`.
    ///
    /// Performs zero heap allocations for both `Binary` (formats into `buf`) and `Raw`
    /// (borrows the boxed slice directly).
    ///
    /// # Arguments
    ///
    /// - `buf`: Caller-owned `IsoStackBuf` overwritten when `self` is `Binary`.
    ///
    /// # Returns
    ///
    /// Borrowed `&str` tied to the shorter of `self` and `buf`.
    #[inline]
    pub fn as_str_in<'a>(&'a self, buf: &'a mut IsoStackBuf) -> &'a str {
        match self {
            Self::Binary(b) => b.write_to(buf),
            Self::Raw(r) => r,
        }
    }

    /// Materializes an owned ISO-8601 `String` for string-returning APIs.
    ///
    /// # Returns
    ///
    /// Newly allocated `String` containing the exact canonical or preserved raw lexical value.
    #[inline]
    #[must_use]
    pub fn to_iso_string(&self) -> String {
        let mut buf = IsoStackBuf::new();
        String::from(self.as_str_in(&mut buf))
    }

    /// Returns `true` when this value represents the empty string (`Raw("")`).
    ///
    /// `Binary` values always format to at least 10 bytes (`YYYY-MM-DD`), so only `Raw("")`
    /// is empty.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        matches!(self, Self::Raw(r) if r.is_empty())
    }
}

impl CalendarTime {
    /// Constructs a timezone-less binary `xs:time` without fractional seconds or heap allocation.
    ///
    /// # Arguments
    ///
    /// - `hour`: Hour of day (`0..=24`; `24` requires `minute == 0 && second == 0`).
    /// - `minute`: Minute of hour (`0..=59`).
    /// - `second`: Second of minute (`0..=59`).
    ///
    /// # Returns
    ///
    /// `CalendarTime::Binary` with `nanos = 0`, `frac_digits = 0`, and `tz = CalendarTz::none()`.
    #[inline]
    #[must_use]
    pub const fn from_hms(hour: u8, minute: u8, second: u8) -> Self {
        Self::Binary(BinaryTime::from_hms(hour, minute, second))
    }

    /// Fallibly parses a lexical `xs:time` into `Binary` (zero heap allocation) or `Raw`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if allocating the `Raw` fallback string fails.
    pub fn try_parse_or_raw(s: &str) -> dfdl_types::error::DFDLResult<Self> {
        match parse_binary_time(s) {
            Some(b) => Ok(Self::Binary(b)),
            None => Ok(Self::Raw(CalendarDate::try_box_str(s)?)),
        }
    }

    /// Parses a lexical `xs:time` into `Binary` (zero heap allocation) or preserves `s` in `Raw`.
    ///
    /// Callers requiring explicit OOM propagation should prefer [`Self::try_parse_or_raw`].
    ///
    /// # Arguments
    ///
    /// - `s`: Input time string slice.
    ///
    /// # Returns
    ///
    /// `CalendarTime::Binary` when `s` is canonical with `0..=9` fractional digits; otherwise `Raw`.
    #[must_use]
    pub fn parse_or_raw(s: &str) -> Self {
        match parse_binary_time(s) {
            Some(b) => Self::Binary(b),
            None => Self::Raw(Box::from(s)),
        }
    }

    /// Extracts the underlying `BinaryTime` when stored in compact binary form.
    ///
    /// # Returns
    ///
    /// `Some(BinaryTime)` for `Self::Binary`, or `None` for `Self::Raw`.
    #[inline]
    #[must_use]
    pub const fn as_binary(&self) -> Option<BinaryTime> {
        match self {
            Self::Binary(b) => Some(*b),
            Self::Raw(_) => None,
        }
    }

    /// Borrows the canonical lexical string using caller-provided stack buffer `buf`.
    ///
    /// # Arguments
    ///
    /// - `buf`: Caller-owned `IsoStackBuf` overwritten when `self` is `Binary`.
    ///
    /// # Returns
    ///
    /// Borrowed `&str` tied to the shorter of `self` and `buf` without heap allocation.
    #[inline]
    pub fn as_str_in<'a>(&'a self, buf: &'a mut IsoStackBuf) -> &'a str {
        match self {
            Self::Binary(b) => b.write_to(buf),
            Self::Raw(r) => r,
        }
    }

    /// Materializes an owned ISO-8601 `String` for string-returning APIs.
    ///
    /// # Returns
    ///
    /// Newly allocated `String` containing the exact formatted or preserved raw time string.
    #[inline]
    #[must_use]
    pub fn to_iso_string(&self) -> String {
        let mut buf = IsoStackBuf::new();
        String::from(self.as_str_in(&mut buf))
    }

    /// Returns `true` when this value represents the empty string (`Raw("")`).
    ///
    /// `Binary` times always format to at least 8 bytes (`HH:MM:SS`).
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        matches!(self, Self::Raw(r) if r.is_empty())
    }
}

impl CalendarDateTime {
    /// Constructs a timezone-less binary `xs:dateTime` without fractional seconds or heap allocation.
    ///
    /// # Arguments
    ///
    /// - `year`: Proleptic year (`-i32::MAX..=i32::MAX`).
    /// - `month`: 1-based calendar month (`1..=12`).
    /// - `day`: 1-based calendar day (`1..=31`).
    /// - `hour`: Hour of day (`0..=24`).
    /// - `minute`: Minute of hour (`0..=59`).
    /// - `second`: Second of minute (`0..=59`).
    ///
    /// # Returns
    ///
    /// `CalendarDateTime::Binary` with `nanos = 0`, `frac_digits = 0`, and `tz = CalendarTz::none()`.
    #[inline]
    #[must_use]
    pub const fn from_ymdhms(
        year: i32,
        month: u8,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
    ) -> Self {
        Self::Binary(BinaryDateTime::from_ymdhms(
            year, month, day, hour, minute, second,
        ))
    }

    /// Fallibly parses a lexical `xs:dateTime` into `Binary` (zero heap allocation) or `Raw`.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::ImplementationLimit` if allocating the `Raw` fallback string fails.
    pub fn try_parse_or_raw(s: &str) -> dfdl_types::error::DFDLResult<Self> {
        match parse_binary_datetime(s) {
            Some(b) => Ok(Self::Binary(b)),
            None => Ok(Self::Raw(CalendarDate::try_box_str(s)?)),
        }
    }

    /// Parses a lexical `xs:dateTime` into `Binary` (zero heap allocation) or preserves `s` in `Raw`.
    ///
    /// Callers requiring explicit OOM propagation should prefer [`Self::try_parse_or_raw`].
    ///
    /// # Arguments
    ///
    /// - `s`: Input date-time string slice.
    ///
    /// # Returns
    ///
    /// `CalendarDateTime::Binary` when `s` is canonical with `0..=9` fractional digits; otherwise `Raw`.
    #[must_use]
    pub fn parse_or_raw(s: &str) -> Self {
        match parse_binary_datetime(s) {
            Some(b) => Self::Binary(b),
            None => Self::Raw(Box::from(s)),
        }
    }

    /// Extracts the underlying `BinaryDateTime` when stored in compact binary form.
    ///
    /// # Returns
    ///
    /// `Some(BinaryDateTime)` for `Self::Binary`, or `None` for `Self::Raw`.
    #[inline]
    #[must_use]
    pub const fn as_binary(&self) -> Option<BinaryDateTime> {
        match self {
            Self::Binary(b) => Some(*b),
            Self::Raw(_) => None,
        }
    }

    /// Borrows the canonical lexical string using caller-provided stack buffer `buf`.
    ///
    /// # Arguments
    ///
    /// - `buf`: Caller-owned `IsoStackBuf` overwritten when `self` is `Binary`.
    ///
    /// # Returns
    ///
    /// Borrowed `&str` tied to the shorter of `self` and `buf` without heap allocation.
    #[inline]
    pub fn as_str_in<'a>(&'a self, buf: &'a mut IsoStackBuf) -> &'a str {
        match self {
            Self::Binary(b) => b.write_to(buf),
            Self::Raw(r) => r,
        }
    }

    /// Materializes an owned ISO-8601 `String` for string-returning APIs.
    ///
    /// # Returns
    ///
    /// Newly allocated `String` containing the exact formatted or preserved raw date-time string.
    #[inline]
    #[must_use]
    pub fn to_iso_string(&self) -> String {
        let mut buf = IsoStackBuf::new();
        String::from(self.as_str_in(&mut buf))
    }

    /// Returns `true` when this value represents the empty string (`Raw("")`).
    ///
    /// `Binary` date-times always format to at least 19 bytes (`YYYY-MM-DDTHH:MM:SS`).
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        matches!(self, Self::Raw(r) if r.is_empty())
    }
}

impl From<&str> for CalendarDate {
    /// Converts a string slice into `CalendarDate` via `parse_or_raw`, preserving non-canonical inputs as `Raw`.
    #[inline]
    fn from(s: &str) -> Self {
        Self::parse_or_raw(s)
    }
}

impl From<String> for CalendarDate {
    /// Converts an owned `String` into `CalendarDate` via `parse_or_raw`, avoiding heap storage when canonical.
    #[inline]
    fn from(s: String) -> Self {
        Self::parse_or_raw(&s)
    }
}

impl From<&str> for CalendarTime {
    /// Converts a string slice into `CalendarTime` via `parse_or_raw`, preserving non-canonical inputs as `Raw`.
    #[inline]
    fn from(s: &str) -> Self {
        Self::parse_or_raw(s)
    }
}

impl From<String> for CalendarTime {
    /// Converts an owned `String` into `CalendarTime` via `parse_or_raw`, avoiding heap storage when canonical.
    #[inline]
    fn from(s: String) -> Self {
        Self::parse_or_raw(&s)
    }
}

impl From<&str> for CalendarDateTime {
    /// Converts a string slice into `CalendarDateTime` via `parse_or_raw`, preserving non-canonical inputs as `Raw`.
    #[inline]
    fn from(s: &str) -> Self {
        Self::parse_or_raw(s)
    }
}

impl From<String> for CalendarDateTime {
    /// Converts an owned `String` into `CalendarDateTime` via `parse_or_raw`, avoiding heap storage when canonical.
    #[inline]
    fn from(s: String) -> Self {
        Self::parse_or_raw(&s)
    }
}

impl PartialEq for CalendarDate {
    /// Compares two `CalendarDate` values for lexical equality.
    ///
    /// Uses direct field comparison when both operands are `Binary` and falls back to
    /// stack-formatted string comparison when either operand is `Raw`.
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            // Fast path: match `push_2d`'s `% 100` formatting so all bit patterns obey `Eq`/`Hash`.
            (Self::Binary(a), Self::Binary(b)) => {
                a.year == b.year
                    && a.month % 100 == b.month % 100
                    && a.day % 100 == b.day % 100
                    && a.tz == b.tz
            }
            _ => {
                // Mixed or `Raw` comparisons format `Binary` onto the stack without heap allocation.
                let mut ba = IsoStackBuf::new();
                let mut bb = IsoStackBuf::new();
                self.as_str_in(&mut ba) == other.as_str_in(&mut bb)
            }
        }
    }
}
impl Eq for CalendarDate {}

impl PartialOrd for CalendarDate {
    /// Delegates partial ordering to the total lexical `Ord` implementation.
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
/// Truncates `nanos` to the top `frac_digits` decimal digits so `BinaryTime`/`BinaryDateTime`
/// equality stays strictly consistent with `Display`, `Raw`, and `Hash` even when public
/// `nanos` contains extra trailing digits past `frac_digits`.
#[inline]
const fn canonical_frac(nanos: u32, frac_digits: u8) -> (u32, u8) {
    if frac_digits == 0 || frac_digits > 9 {
        return (0, 0);
    }
    let scale = match frac_digits {
        1 => 100_000_000,
        2 => 10_000_000,
        3 => 1_000_000,
        4 => 100_000,
        5 => 10_000,
        6 => 1_000,
        7 => 100,
        8 => 10,
        _ => 1,
    };
    // Reduce mod 10^9 to match `IsoStackBuf::push_frac`, which emits only the lowest 9 digits.
    let nanos_mod = nanos % 1_000_000_000;
    let scaled = match nanos_mod.checked_div(scale) {
        Some(v) => v,
        None => 0,
    };
    (scaled, frac_digits)
}

impl Ord for CalendarDate {
    /// Orders `CalendarDate` values **lexicographically** by their canonical or raw string form.
    ///
    /// **Warning**: This is NOT chronological ordering (BCE years, 5-digit years, and mixed
    /// timezone offsets do not sort chronologically as strings). Suitable for `BTreeMap` keys;
    /// use `iso_calendar::calendar_to_utc_instant` for chronological comparisons.
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        let mut ba = IsoStackBuf::new();
        let mut bb = IsoStackBuf::new();
        self.as_str_in(&mut ba).cmp(other.as_str_in(&mut bb))
    }
}

impl Hash for CalendarDate {
    /// Hashes the canonical or raw lexical string so `Binary` and equivalent `Raw` values hash identically.
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        let mut buf = IsoStackBuf::new();
        self.as_str_in(&mut buf).hash(state);
    }
}

impl fmt::Display for CalendarDate {
    /// Writes the canonical ISO-8601 `xs:date` string (or preserved `Raw` text) to `f`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut buf = IsoStackBuf::new();
        f.write_str(self.as_str_in(&mut buf))
    }
}

impl PartialEq for CalendarTime {
    /// Compares two `CalendarTime` values for lexical equality.
    ///
    /// Preserves the distinction between `"-00:00"` and `"+00:00"` while matching
    /// `Binary` values against identical `Raw` strings via stack formatting.
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            // Fast path: compare canonicalized fields so extra `nanos` digits past `frac_digits`
            // never violate `Eq`/`Hash` transitivity with `Raw`.
            (Self::Binary(a), Self::Binary(b)) => {
                a.hour % 100 == b.hour % 100
                    && a.minute % 100 == b.minute % 100
                    && a.second % 100 == b.second % 100
                    && a.tz == b.tz
                    && canonical_frac(a.nanos, a.frac_digits)
                        == canonical_frac(b.nanos, b.frac_digits)
            }
            _ => {
                let mut ba = IsoStackBuf::new();
                let mut bb = IsoStackBuf::new();
                self.as_str_in(&mut ba) == other.as_str_in(&mut bb)
            }
        }
    }
}
impl Eq for CalendarTime {}

impl PartialOrd for CalendarTime {
    /// Delegates partial ordering to the total lexical `Ord` implementation.
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for CalendarTime {
    /// Orders `CalendarTime` values **lexicographically** by their formatted or raw string form.
    ///
    /// **Warning**: This is NOT chronological ordering (mixed timezone offsets do not sort
    /// chronologically as strings). Suitable for `BTreeMap` keys; use
    /// `iso_calendar::calendar_to_utc_instant` for chronological comparisons.
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        let mut ba = IsoStackBuf::new();
        let mut bb = IsoStackBuf::new();
        self.as_str_in(&mut ba).cmp(other.as_str_in(&mut bb))
    }
}

impl Hash for CalendarTime {
    /// Hashes the formatted or raw lexical string so `Hash` stays consistent with `Eq`.
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        let mut buf = IsoStackBuf::new();
        self.as_str_in(&mut buf).hash(state);
    }
}

impl fmt::Display for CalendarTime {
    /// Writes the canonical ISO-8601 `xs:time` string (or preserved `Raw` text) to `f`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut buf = IsoStackBuf::new();
        f.write_str(self.as_str_in(&mut buf))
    }
}

impl PartialEq for CalendarDateTime {
    /// Compares two `CalendarDateTime` values for lexical equality.
    ///
    /// Uses direct field comparison for `Binary`/`Binary` pairs and stack-formatted string
    /// comparison whenever either operand is `Raw`.
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            // Fast path: compare canonicalized fields so extra `nanos` digits past `frac_digits`
            // never violate `Eq`/`Hash` transitivity with `Raw`.
            (Self::Binary(a), Self::Binary(b)) => {
                a.year == b.year
                    && a.month % 100 == b.month % 100
                    && a.day % 100 == b.day % 100
                    && a.hour % 100 == b.hour % 100
                    && a.minute % 100 == b.minute % 100
                    && a.second % 100 == b.second % 100
                    && a.tz == b.tz
                    && canonical_frac(a.nanos, a.frac_digits)
                        == canonical_frac(b.nanos, b.frac_digits)
            }
            _ => {
                let mut ba = IsoStackBuf::new();
                let mut bb = IsoStackBuf::new();
                self.as_str_in(&mut ba) == other.as_str_in(&mut bb)
            }
        }
    }
}
impl Eq for CalendarDateTime {}

impl PartialOrd for CalendarDateTime {
    /// Delegates partial ordering to the total lexical `Ord` implementation.
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for CalendarDateTime {
    /// Orders `CalendarDateTime` values **lexicographically** by their formatted or raw string form.
    ///
    /// **Warning**: This is NOT chronological ordering (BCE years, 5-digit years, and mixed
    /// timezone offsets do not sort chronologically as strings). Suitable for `BTreeMap` keys;
    /// use `iso_calendar::calendar_to_utc_instant` for chronological comparisons.
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        let mut ba = IsoStackBuf::new();
        let mut bb = IsoStackBuf::new();
        self.as_str_in(&mut ba).cmp(other.as_str_in(&mut bb))
    }
}

impl Hash for CalendarDateTime {
    /// Hashes the formatted or raw lexical string so `Hash` stays consistent with `Eq`.
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        let mut buf = IsoStackBuf::new();
        self.as_str_in(&mut buf).hash(state);
    }
}

impl fmt::Display for CalendarDateTime {
    /// Writes the canonical ISO-8601 `xs:dateTime` string (or preserved `Raw` text) to `f`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut buf = IsoStackBuf::new();
        f.write_str(self.as_str_in(&mut buf))
    }
}

/// Parses two ASCII decimal digit bytes into a `u8` in `0..=99`.
///
/// # Arguments
///
/// - `b0`: Tens-place ASCII byte (`b'0'..=b'9'`).
/// - `b1`: Ones-place ASCII byte (`b'0'..=b'9'`).
///
/// # Returns
///
/// `Some(value)` when both bytes are ASCII digits, or `None` otherwise.
#[inline]
pub fn parse_2ascii(b0: u8, b1: u8) -> Option<u8> {
    if !b0.is_ascii_digit() || !b1.is_ascii_digit() {
        return None;
    }
    Some(
        b0.saturating_sub(b'0')
            .saturating_mul(10)
            .saturating_add(b1.saturating_sub(b'0')),
    )
}

/// Parses the timezone-stripped core of an XSD `xs:date` (`[-]YYYY+-MM-DD`).
///
/// Enforces strict XSD 1.0 date rules via `parse_xsd_date_core_fields`: at least 4 ASCII year
/// digits (no superfluous leading zeros on 5+ digit years, forbids both `"0000"` and `"-0000"`,
/// year within `-i32::MAX..=i32::MAX`), 2-digit month in `1..=12`, and proleptic Gregorian
/// month-length / leap-year day validation.
///
/// # Arguments
///
/// - `core`: Date prefix after stripping any trailing XSD timezone suffix.
///
/// # Returns
///
/// `Some((year, month, day))` on valid canonical date syntax, or `None` to trigger `Raw` fallback.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`date` lexical rules)
fn parse_binary_date_core(core: &str) -> Option<(i32, u8, u8)> {
    // Reuse the single XSD 1.0 date validator (rejects year 0000, non-leap Feb 29, and invalid days).
    let (is_neg, y_s, month, day) = crate::iso_calendar::parse_xsd_date_core_fields(core, false)?;
    let abs_y = y_s.parse::<i32>().ok()?;
    let year = if is_neg { abs_y.checked_neg()? } else { abs_y };
    let month_u8 = u8::try_from(month).ok()?;
    let day_u8 = u8::try_from(day).ok()?;
    Some((year, month_u8, day_u8))
}

/// Parses the timezone-stripped core of an XSD `xs:time` (`HH:MM:SS[.f{1,9}]`).
///
/// Scales up to 9 fractional second digits into nanoseconds while retaining the original
/// digit count (`frac_digits`), and enforces XSD clock bounds including midnight `"24:00:00"`.
///
/// # Arguments
///
/// - `core`: Time slice after stripping any trailing XSD timezone suffix.
///
/// # Returns
///
/// `Some((hour, minute, second, nanos, frac_digits))` if valid and representable in `BinaryTime`,
/// or `None` to preserve the input as `Raw` (e.g. trailing dot `"12:00:00."` or `> 9` digits).
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`time` lexical rules and `24:00:00`)
fn parse_binary_time_core(core: &str) -> Option<(u8, u8, u8, u32, u8)> {
    // Separate optional fractional seconds; reject empty (`"12:00:00."`) or `> 9`-digit fractions.
    let (clock, frac_opt) = match core.split_once('.') {
        Some((c, f)) => {
            if f.is_empty() || f.len() > 9 || !f.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            (c, Some(f))
        }
        None => (core, None),
    };
    // Require exact 8-byte `HH:MM:SS` ASCII layout.
    let [h0, h1, b':', m0, m1, b':', s0, s1] = *clock.as_bytes() else {
        return None;
    };
    let hour = parse_2ascii(h0, h1)?;
    let minute = parse_2ascii(m0, m1)?;
    let second = parse_2ascii(s0, s1)?;
    // Parse fractional digits and right-pad with zeros to nanosecond units (10^-9 s).
    let mut nanos = 0u32;
    let frac_digits = if let Some(f) = frac_opt {
        for &fb in f.as_bytes() {
            nanos = nanos
                .saturating_mul(10)
                .saturating_add(u32::from(fb.saturating_sub(b'0')));
        }
        for _ in f.len()..9 {
            nanos = nanos.saturating_mul(10);
        }
        f.len() as u8
    } else {
        0
    };
    // Allow `00:00:00..=23:59:59.999999999` plus exact XSD end-of-day `"24:00:00"`.
    let valid_clock = (hour <= 23 && minute <= 59 && second <= 59)
        || (hour == 24 && minute == 0 && second == 0 && nanos == 0);
    if !valid_clock {
        return None;
    }
    Some((hour, minute, second, nanos, frac_digits))
}

/// Attempts to parse `s` into a canonical `BinaryDate` with lossless round-trip verification.
///
/// Splits the optional trailing XSD timezone suffix via `split_xsd_tz_suffix`, parses the
/// timezone and date core, and verifies that re-formatting into `IsoStackBuf` equals `s`.
///
/// # Arguments
///
/// - `s`: Candidate `xs:date` lexical string.
///
/// # Returns
///
/// `Some(BinaryDate)` only when `out.write_to(&mut buf) == s`; otherwise `None`.
fn parse_binary_date(s: &str) -> Option<BinaryDate> {
    let (core, tz_raw) = crate::iso_calendar::split_xsd_tz_suffix(s);
    let tz = CalendarTz::parse_suffix(tz_raw)?;
    let (year, month, day) = parse_binary_date_core(core)?;
    let out = BinaryDate {
        year,
        tz,
        month,
        day,
    };
    // Final lossless guard: reject any input whose canonical serialization differs from `s`.
    let mut buf = IsoStackBuf::new();
    (out.write_to(&mut buf) == s).then_some(out)
}

/// Attempts to parse `s` into a canonical `BinaryTime` with lossless round-trip verification.
///
/// Splits the optional trailing XSD timezone suffix via `split_xsd_tz_suffix`, parses the
/// timezone and time core, and confirms byte-for-byte round-trip equality.
///
/// # Arguments
///
/// - `s`: Candidate `xs:time` lexical string.
///
/// # Returns
///
/// `Some(BinaryTime)` only when `out.write_to(&mut buf) == s`; otherwise `None`.
fn parse_binary_time(s: &str) -> Option<BinaryTime> {
    let (core, tz_raw) = crate::iso_calendar::split_xsd_tz_suffix(s);
    let tz = CalendarTz::parse_suffix(tz_raw)?;
    let (hour, minute, second, nanos, frac_digits) = parse_binary_time_core(core)?;
    let out = BinaryTime {
        nanos,
        tz,
        hour,
        minute,
        second,
        frac_digits,
    };
    // Final lossless guard: reject any input whose canonical serialization differs from `s`.
    let mut buf = IsoStackBuf::new();
    (out.write_to(&mut buf) == s).then_some(out)
}

/// Attempts to parse `s` into a canonical `BinaryDateTime` with lossless round-trip verification.
///
/// Requires a single `'T'` delimiter separating the date core from the time+timezone suffix,
/// parses all fields, and confirms byte-for-byte round-trip equality via `IsoStackBuf`.
///
/// # Arguments
///
/// - `s`: Candidate `xs:dateTime` lexical string.
///
/// # Returns
///
/// `Some(BinaryDateTime)` only when `out.write_to(&mut buf) == s`; otherwise `None`.
fn parse_binary_datetime(s: &str) -> Option<BinaryDateTime> {
    // Split on `'T'`; lowercase `'t'` or space separators fall back to `Raw`.
    let (date_core, time_part) = s.split_once('T')?;
    let (year, month, day) = parse_binary_date_core(date_core)?;
    let (time_core, tz_raw) = crate::iso_calendar::split_xsd_tz_suffix(time_part);
    let tz = CalendarTz::parse_suffix(tz_raw)?;
    let (hour, minute, second, nanos, frac_digits) = parse_binary_time_core(time_core)?;
    let out = BinaryDateTime {
        year,
        nanos,
        tz,
        month,
        day,
        hour,
        minute,
        second,
        frac_digits,
    };
    // Final lossless guard: reject any input whose canonical serialization differs from `s`.
    let mut buf = IsoStackBuf::new();
    (out.write_to(&mut buf) == s).then_some(out)
}

// Compile-time layout invariants preventing accidental struct growth in `DfdlValue`.
const _: () = assert!(core::mem::size_of::<BinaryDate>() == 8);
const _: () = assert!(core::mem::size_of::<BinaryTime>() == 12);
const _: () = assert!(core::mem::size_of::<BinaryDateTime>() == 16);

/// Unit tests covering compact layout budgets, zero-allocation constructors, lossless
/// round-trips across edge cases, `Raw` fallbacks, and cross-variant equality semantics.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use core::mem::size_of;

    /// Verifies exact struct byte sizes (`CalendarTz`=2, `BinaryDate`=8, `BinaryTime`=12,
    /// `BinaryDateTime`=16, `DfdlValue`<=32) and stack formatting of `from_ymd`/`from_hms`/`from_ymdhms`.
    #[test]
    fn test_binary_calendar_sizes_and_zero_alloc_constructors() {
        // Assert ABI size budgets for all inline calendar structs and enclosing `DfdlValue`.
        assert_eq!(size_of::<CalendarTz>(), 2);
        assert_eq!(size_of::<BinaryDate>(), 8);
        assert_eq!(size_of::<BinaryTime>(), 12);
        assert_eq!(size_of::<BinaryDateTime>(), 16);
        assert!(size_of::<crate::DfdlValue>() <= 32);

        // Act & Assert: format zero-allocation binary constructors into a shared stack buffer.
        let mut buf = IsoStackBuf::new();
        assert_eq!(
            CalendarDate::from_ymd(2026, 12, 18).as_str_in(&mut buf),
            "2026-12-18"
        );
        assert_eq!(
            CalendarTime::from_hms(7, 5, 9).as_str_in(&mut buf),
            "07:05:09"
        );
        assert_eq!(
            CalendarDateTime::from_ymdhms(1970, 1, 1, 0, 0, 0).as_str_in(&mut buf),
            "1970-01-01T00:00:00"
        );
    }

    /// Verifies lossless round-trips for canonical dates/times/dateTimes (year 0, negative years,
    /// 5-digit years, `24:00:00`, trailing fractional zeros, `-00:00` vs `+00:00`, `+/-14:00`),
    /// `Raw` fallback on invalid or >9-digit fractional inputs, and `PartialEq` consistency.
    #[test]
    fn test_calendar_lossless_roundtrip_edge_cases_and_raw_fallback() {
        // Canonical dates that must fit in `BinaryDate` and round-trip verbatim.
        let cases_date = [
            "2024-02-29",
            "-0001-02-29",
            "-0001-12-31",
            "12000-01-02Z",
            "2024-05-01+02:00",
            "2024-05-01-00:00",
            "2024-05-01+00:00",
            "2024-05-01+14:00",
            "2024-05-01-14:00",
        ];
        for s in cases_date {
            let parsed = CalendarDate::parse_or_raw(s);
            assert!(parsed.as_binary().is_some(), "expected Binary for {s}");
            assert_eq!(parsed.to_iso_string(), s);
        }

        // Malformed, year-0000, non-leap Feb 29, padded, negative-zero, and out-of-range dates -> `Raw`.
        for raw in [
            "",
            " 2024-05-01",
            "0000-01-01",
            "-0004-02-29",
            "2024-02-31",
            "02024-01-01",
            "-0000-01-01",
            "2024-13-01",
            "not-a-date",
        ] {
            let parsed = CalendarDate::parse_or_raw(raw);
            assert!(parsed.as_binary().is_none(), "expected Raw for {raw:?}");
            assert_eq!(parsed.to_iso_string(), raw);
        }

        // Canonical times including `24:00:00`, variable fractional widths, and offsets.
        let cases_time = [
            "00:00:00",
            "23:59:59",
            "24:00:00",
            "12:34:56.1",
            "12:34:56.100",
            "12:34:56.0001",
            "12:34:56.123456789Z",
            "12:34:56.00-05:30",
        ];
        for s in cases_time {
            let parsed = CalendarTime::parse_or_raw(s);
            assert!(parsed.as_binary().is_some(), "expected Binary for {s}");
            assert_eq!(parsed.to_iso_string(), s);
        }

        // Invalid times (`24:00:01`, `24:00:00.1`, `25:00:00`, trailing `.`, 10+ frac digits) -> `Raw`.
        for raw in [
            "",
            "12:00:00.",
            "12:00:00.1234567890",
            "24:00:01",
            "24:00:00.1",
            "25:00:00",
        ] {
            let parsed = CalendarTime::parse_or_raw(raw);
            assert!(parsed.as_binary().is_none(), "expected Raw for {raw:?}");
            assert_eq!(parsed.to_iso_string(), raw);
        }

        // Canonical dateTimes combining XSD 1.0 negative leap year `-0001`, `24:00:00`, fractional zeros, and +/-00:00.
        let cases_dt = [
            "1970-01-01T00:00:00Z",
            "-0001-02-29T24:00:00.000-05:00",
            "2026-12-18T06:44:01.005+00:00",
            "2026-12-18T06:44:01.005-00:00",
        ];
        for s in cases_dt {
            let parsed = CalendarDateTime::parse_or_raw(s);
            assert!(parsed.as_binary().is_some(), "expected Binary for {s}");
            assert_eq!(parsed.to_iso_string(), s);
        }
        // XSD 1.0 forbids year 0 and `-0004-02-29`; preserved losslessly in `Raw`.
        let non_leap = CalendarDateTime::parse_or_raw("-0004-02-29T24:00:00.000-05:00");
        assert!(non_leap.as_binary().is_none());
        assert_eq!(non_leap.to_iso_string(), "-0004-02-29T24:00:00.000-05:00");

        // Verify Binary/Binary/Raw Eq transitivity when public `nanos` carries extra digits past `frac_digits`.
        let t_extra = CalendarTime::Binary(BinaryTime {
            nanos: 123_456_789,
            tz: CalendarTz::none(),
            hour: 0,
            minute: 0,
            second: 0,
            frac_digits: 3,
        });
        let t_clean = CalendarTime::Binary(BinaryTime {
            nanos: 123_000_000,
            tz: CalendarTz::none(),
            hour: 0,
            minute: 0,
            second: 0,
            frac_digits: 3,
        });
        let t_raw = CalendarTime::Raw(Box::from("00:00:00.123"));
        assert_eq!(t_extra, t_raw);
        assert_eq!(t_clean, t_raw);
        assert_eq!(t_extra, t_clean);

        let dt_extra = CalendarDateTime::Binary(BinaryDateTime {
            year: 2024,
            nanos: 123_456_789,
            tz: CalendarTz::utc_z(),
            month: 1,
            day: 1,
            hour: 0,
            minute: 0,
            second: 0,
            frac_digits: 3,
        });
        let dt_clean = CalendarDateTime::Binary(BinaryDateTime {
            year: 2024,
            nanos: 123_000_000,
            tz: CalendarTz::utc_z(),
            month: 1,
            day: 1,
            hour: 0,
            minute: 0,
            second: 0,
            frac_digits: 3,
        });
        let dt_raw = CalendarDateTime::Raw(Box::from("2024-01-01T00:00:00.123Z"));
        assert_eq!(dt_extra, dt_raw);
        assert_eq!(dt_clean, dt_raw);
        assert_eq!(dt_extra, dt_clean);

        // Verify Raw vs Binary equality and distinct -00:00 vs +00:00 lexical spellings.
        let neg_z = CalendarTime::parse_or_raw("12:00:00-00:00");
        let pos_z = CalendarTime::parse_or_raw("12:00:00+00:00");
        assert_ne!(neg_z, pos_z);
        assert_eq!(
            CalendarTime::parse_or_raw("12:00:00"),
            CalendarTime::from_hms(12, 0, 0)
        );
        let long_raw = CalendarTime::parse_or_raw("12:00:00.1234567890");
        assert_eq!(
            long_raw,
            CalendarTime::Raw(Box::from("12:00:00.1234567890"))
        );

        // Verify `nanos >= 1_000_000_000` obeys Eq/Ord/Hash transitivity with `push_frac` mod 10^9.
        let t_over = CalendarTime::Binary(BinaryTime {
            nanos: 1_123_000_000,
            tz: CalendarTz::none(),
            hour: 0,
            minute: 0,
            second: 0,
            frac_digits: 3,
        });
        assert_eq!(t_over, t_clean);
        assert_eq!(t_over, t_raw);
        assert_eq!(t_over.cmp(&t_clean), Ordering::Equal);
        assert_eq!(t_over.to_iso_string(), "00:00:00.123");

        let dt_over = CalendarDateTime::Binary(BinaryDateTime {
            year: 2024,
            nanos: 1_123_000_000,
            tz: CalendarTz::utc_z(),
            month: 1,
            day: 1,
            hour: 0,
            minute: 0,
            second: 0,
            frac_digits: 3,
        });
        assert_eq!(dt_over, dt_clean);
        assert_eq!(dt_over, dt_raw);
        assert_eq!(dt_over.cmp(&dt_clean), Ordering::Equal);
        assert_eq!(dt_over.to_iso_string(), "2024-01-01T00:00:00.123Z");

        // Verify `push_2d` masks out-of-range public fields >= 100 to ASCII digits and preserves Eq/Ord.
        let d_wrap = CalendarDate::Binary(BinaryDate {
            year: 2024,
            tz: CalendarTz::none(),
            month: 105,
            day: 212,
        });
        let d_norm = CalendarDate::from_ymd(2024, 5, 12);
        assert_eq!(d_wrap.to_iso_string(), "2024-05-12");
        assert_eq!(d_wrap, d_norm);
        assert_eq!(d_wrap.cmp(&d_norm), Ordering::Equal);

        // Verify fallible `try_parse_or_raw` for canonical (Binary) and fallback (Raw) inputs.
        assert!(CalendarDate::try_parse_or_raw("2024-02-29")
            .unwrap()
            .as_binary()
            .is_some());
        assert_eq!(
            CalendarDate::try_parse_or_raw("0000-01-01")
                .unwrap()
                .to_iso_string(),
            "0000-01-01"
        );
        assert_eq!(
            CalendarTime::try_parse_or_raw("12:00:00.1234567890")
                .unwrap()
                .to_iso_string(),
            "12:00:00.1234567890"
        );
        assert!(CalendarDateTime::try_parse_or_raw("2024-01-01T00:00:00Z")
            .unwrap()
            .as_binary()
            .is_some());
    }
}
