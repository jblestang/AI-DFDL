//! Hand-written, zero-allocation native Rust encoder and decoder for FakeTDL tactical messaging.
//!
//! # Architecture & Benchmarking Role
//!
//! This module provides direct, safe binary serialization and deserialization for the
//! FakeTDL tactical data link message set, used as the baseline reference implementation
//! in `dfdl-benchmark`:
//! - [`TrackMessage`]: 64-byte tactical track report (initiator `'T'`, `0x54`)
//! - [`RawTrackMessage`]: 64-byte schema-symmetrical track representation matching JIT field extraction
//! - [`IdentityMessage`]: 64-byte entity identification report (initiator `'D'`, `0x44`)
//! - [`AckMessage`]: 64-byte tactical acknowledgement report (initiator `'A'`, `0x41`)
//! - [`FakeTdlMessage`]: Discriminated sum type over the 3 message kinds (`fakeTDL`)
//! - [`FakeTdlFile`]: Sequence of contiguous 64-byte FakeTDL frames (`fakeTDLFile`)
//!
//! Benchmarking this native codec alongside the interpreted and JIT-compiled DFDL engine
//! measures the exact latency and throughput overhead introduced by schema interpretation,
//! runtime validation, and generic infoset construction.
//!
//! # Wire Format Invariants
//!
//! Every FakeTDL frame conforms to the `fakeTDL:baseFormat` and `fakeTDL:msg` definitions:
//! - **Fixed frame size**: [`MESSAGE_LEN`] = 64 bytes (`dfdl:lengthKind="explicit"`, `dfdl:length="64"`).
//! - **Byte order**: Big-endian (`dfdl:byteOrder="bigEndian"`, `dfdl:binaryNumberRep="binary"`).
//! - **Floating point**: IEEE-754 single precision (`dfdl:binaryFloatRep="ieee"`).
//! - **Timestamps**: 3-byte packed BCD `hhmmss` in UTC (`dfdl:binaryCalendarRep="bcd"`).
//! - **Text fields**: 7-bit ASCII (`dfdl:encoding="ascii"`), unpadded except `desc` (NUL-padded).
//! - **Frame padding**: Unused trailing frame bytes are filled with [`FILL_BYTE`] (`'X'`, `0x58`).
//!
//! ```text
//! Offset  Track ('T')           Identity ('D')        Ack ('A')
//! ------  --------------------  --------------------  --------------------
//! 0       'T' (1B)              'D' (1B)              'A' (1B)
//! 1..6    source (5B ASCII)     source (5B ASCII)     source (5B ASCII)
//! 6..9    send_time (3B BCD)    send_time (3B BCD)    send_time (3B BCD)
//! 9       must_ack (1B bool)    must_ack (1B bool)    dest (5B ASCII, 9..14)
//! 10..14  message_id (u32 BE)   message_id (u32 BE)   count (u16 BE, 14..16)
//! 14..18  source_lat (f32 BE)   track_num (5B, 14..19) items[0..count]
//! 18..22  source_lon (f32 BE)   time (3B BCD, 19..22)   (4B u32 BE each,
//! 22..24  source_elev (i16 BE)  iff (1B, 22)            max 12 items, 16..64)
//! 24..29  track_num (5B ASCII)  cat (1B, 23)          trailing fill 'X'
//! 29..32  time (3B BCD)         entity_type (u16, 24..26)
//! 32..36  lat (f32 BE)          desc (38B NUL-padded ASCII, 26..64)
//! 36..40  lon (f32 BE)
//! 40..42  elev (i16 BE)
//! 42..44  point_type, quality
//! 44..48  course (u16), speed (u16)
//! 48..64  fill 'X' (16B)
//! ```
//!
//! # Normative References
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Length properties (`lengthKind`, `length`, `lengthUnits`)
//! - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — BCD binary numbers
//! - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) — IEEE binary floating-point numbers
//! - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) — Binary boolean representations
//! - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) — Binary BCD calendar representations
//! - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) — Fill byte (`dfdl:fillByte`)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) — Choice dispatch (`choiceDispatchKey` / `choiceBranchKey`)
//! - [FakeTDL DFDL Schema](https://github.com/DFDLSchemas/faketdl)

use std::fmt;

/// Fixed length of every FakeTDL message frame in bytes (`64`).
///
/// Corresponds to the `fakeTDL:msg` format definition (`dfdl:lengthKind="explicit"`,
/// `dfdl:length="64"`, `dfdl:lengthUnits="bytes"`). Every message in a [`FakeTdlFile`]
/// occupies an exact 64-byte slot regardless of payload length.
///
/// # Normative References
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) — `dfdl:lengthKind`
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) — `dfdl:length` and `dfdl:lengthUnits`
pub const MESSAGE_LEN: usize = 64;

/// Fill byte character used to pad unused trailing bytes in a FakeTDL frame (`'X'`, `0x58`).
///
/// Corresponds to `dfdl:fillByte="X"` in `fakeTDL:baseFormat`. Applied to bytes
/// `[48..64)` of [`TrackMessage`] / [`RawTrackMessage`] and the unused tail of
/// [`AckMessage`] after all `items` are serialized. Note that [`IdentityMessage`]
/// pads its `desc` string with NUL (`0x00`) rather than [`FILL_BYTE`].
///
/// # Normative References
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) — `dfdl:fillByte`
pub const FILL_BYTE: u8 = b'X';

/// Error type returned when native FakeTDL decoding fails.
///
/// Distinguishes structural framing errors (short frames, unknown message
/// initiator), wire encoding violations (non-decimal BCD nibbles, out-of-range
/// `AckMessage` count), and domain enumeration mismatches (`TrackPointType`,
/// `TrackPointQuality`, `Iff`, `Category`).
///
/// # Normative References
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — Packed/BCD digit constraints
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) — Choice dispatch branch selection
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeCodecError {
    /// Input buffer is too short or trailing remainder is not a multiple of [`MESSAGE_LEN`] (64 bytes).
    UnexpectedEof {
        /// Minimum number of bytes required for the current message or field slice.
        expected: usize,
        /// Actual number of bytes available in the input slice or trailing remainder.
        actual: usize,
    },
    /// Unknown message initiator byte at offset `0` (expected `'T'`, `'D'`, or `'A'`).
    UnknownMessageType {
        /// Raw ASCII initiator byte encountered at byte offset `0`.
        byte: u8,
    },
    /// Invalid Binary-Coded Decimal (BCD) byte where either high or low nibble exceeds `9`.
    InvalidBcd {
        /// Raw byte whose upper (`b >> 4`) or lower (`b & 0x0F`) nibble is in `0xA..=0xF`.
        byte: u8,
    },
    /// Invalid track point type character at wire offset `42`.
    InvalidPointType {
        /// Raw byte encountered (expected `'S'`, `'W'`, or `'E'`).
        byte: u8,
    },
    /// Invalid track point quality character at wire offset `43`.
    InvalidQuality {
        /// Raw byte encountered (expected `'E'` or `'A'`).
        byte: u8,
    },
    /// Invalid IFF (Identification Friend or Foe) character at wire offset `22`.
    InvalidIff {
        /// Raw byte encountered (expected `'U'`, `'F'`, or `'E'`).
        byte: u8,
    },
    /// Invalid tactical entity category character at wire offset `23`.
    InvalidCategory {
        /// Raw byte encountered (expected `'L'`, `'S'`, `'U'`, `'A'`, or `'W'`).
        byte: u8,
    },
    /// Invalid [`AckMessage`] item count at wire offsets `[14..16)` (must be in `1..=12`).
    InvalidAckCount {
        /// Big-endian `u16` count decoded from the wire frame.
        count: u16,
    },
}

impl fmt::Display for NativeCodecError {
    /// Formats a human-readable diagnostic describing the framing, BCD, or enumeration failure.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Format both raw hex byte and printable/escaped character for byte-level diagnostics.
        match self {
            Self::UnexpectedEof { expected, actual } => {
                write!(
                    f,
                    "unexpected EOF: expected at least {expected} bytes, got {actual}"
                )
            }
            Self::UnknownMessageType { byte } => {
                write!(
                    f,
                    "unknown message type initiator: 0x{byte:02X} ('{}')",
                    *byte as char
                )
            }
            Self::InvalidBcd { byte } => {
                write!(f, "invalid BCD byte: 0x{byte:02X}")
            }
            Self::InvalidPointType { byte } => {
                write!(f, "invalid point type: 0x{byte:02X} ('{}')", *byte as char)
            }
            Self::InvalidQuality { byte } => {
                write!(f, "invalid quality: 0x{byte:02X} ('{}')", *byte as char)
            }
            Self::InvalidIff { byte } => {
                write!(f, "invalid IFF: 0x{byte:02X} ('{}')", *byte as char)
            }
            Self::InvalidCategory { byte } => {
                write!(f, "invalid category: 0x{byte:02X} ('{}')", *byte as char)
            }
            Self::InvalidAckCount { count } => {
                write!(f, "invalid ack item count: {count} (must be 1..=12)")
            }
        }
    }
}

impl std::error::Error for NativeCodecError {}

/// Represents a 24-hour time of day (`hhmmss`) stored in 3-byte Binary Coded Decimal (BCD).
///
/// Corresponds to the `fakeTDL:timeOfDay` simple type (`xs:time` with
/// `dfdl:calendarPatternKind="explicit"`, `dfdl:calendarPattern="hhmmss"`,
/// `dfdl:binaryCalendarRep="bcd"`, `dfdl:calendarTimeZone="UTC"`, `dfdl:length="3"`).
/// Each byte encodes two decimal digits: high nibble = tens place, low nibble = ones place.
///
/// # Normative References
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — Unsigned BCD encoding
/// - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) — Binary calendar representation
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TimeOfDay {
    /// Hours component in 24-hour UTC time (valid range `0..=23`).
    pub hours: u8,
    /// Minutes component (valid range `0..=59`).
    pub minutes: u8,
    /// Seconds component (valid range `0..=59`).
    pub seconds: u8,
}

impl TimeOfDay {
    /// Creates a new [`TimeOfDay`] from explicit hour, minute, and second components.
    ///
    /// # Arguments
    /// * `hours` - Hour of day (`0..=23`).
    /// * `minutes` - Minute of hour (`0..=59`).
    /// * `seconds` - Second of minute (`0..=59`).
    ///
    /// # Returns
    /// A [`TimeOfDay`] value storing the provided components without calendar range clamping.
    #[must_use]
    pub const fn new(hours: u8, minutes: u8, seconds: u8) -> Self {
        Self {
            hours,
            minutes,
            seconds,
        }
    }

    /// Decodes a [`TimeOfDay`] from a 3-byte unsigned BCD slice (`[hh, mm, ss]`).
    ///
    /// Validates that every nibble in all three bytes is a decimal digit (`0..=9`);
    /// calendar bounds (`hours < 24`, `minutes < 60`, `seconds < 60`) are not
    /// enforced at decode time, matching well-formedness vs validation separation.
    ///
    /// # Arguments
    /// * `raw` - 3-byte array `[hours_bcd, minutes_bcd, seconds_bcd]`.
    ///
    /// # Returns
    /// Decoded [`TimeOfDay`] with decimal `hours`, `minutes`, and `seconds`.
    ///
    /// # Errors
    /// Returns [`NativeCodecError::InvalidBcd`] if any high or low nibble is greater than `9`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — BCD digit validation
    /// - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) — Binary BCD calendar
    pub fn from_bcd(raw: &[u8; 3]) -> Result<Self, NativeCodecError> {
        // Unpack a single packed-BCD byte into a two-digit decimal integer `0..=99`.
        let decode_byte = |b: u8| -> Result<u8, NativeCodecError> {
            let high = b >> 4;
            let low = b & 0x0F;
            // Reject hex nibbles 0xA..=0xF as invalid unsigned BCD digits.
            if high > 9 || low > 9 {
                return Err(NativeCodecError::InvalidBcd { byte: b });
            }
            // Both nibbles are <= 9, so result is at most 99 (no u8 overflow).
            Ok(high.wrapping_mul(10).wrapping_add(low))
        };

        let hours = decode_byte(raw[0])?;
        let minutes = decode_byte(raw[1])?;
        let seconds = decode_byte(raw[2])?;
        Ok(Self {
            hours,
            minutes,
            seconds,
        })
    }

    /// Encodes this [`TimeOfDay`] into a 3-byte packed BCD array (`[hh, mm, ss]`).
    ///
    /// # Returns
    /// A 3-byte array `[hours_bcd, minutes_bcd, seconds_bcd]` ready for wire emission.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) — Binary BCD calendar
    #[must_use]
    pub const fn to_bcd(&self) -> [u8; 3] {
        [
            encode_bcd_byte(self.hours),
            encode_bcd_byte(self.minutes),
            encode_bcd_byte(self.seconds),
        ]
    }
}

/// Encodes an integer value in `0..=99` into a single packed BCD byte.
///
/// Values `>= 100` wrap modulo 100 via `(v / 10) % 10` so both nibbles always
/// remain valid decimal digits (`0..=9`).
///
/// # Arguments
/// * `v` - Decimal component (`0..=99` for standard time fields).
///
/// # Returns
/// Packed BCD byte `(tens << 4) | ones`.
///
/// # Normative References
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — Packed BCD representation
const fn encode_bcd_byte(v: u8) -> u8 {
    let high = (v / 10) % 10;
    let low = v % 10;
    (high << 4) | low
}

impl fmt::Display for TimeOfDay {
    /// Formats the timestamp as zero-padded `HH:MM:SS` UTC text.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:02}:{:02}:{:02}",
            self.hours, self.minutes, self.seconds
        )
    }
}

/// Track point geometry classification (`fakeTDL:trackPointType`).
///
/// Encoded on the wire as a 1-byte ASCII string (`dfdl:lengthKind="implicit"` from
/// `xs:minLength=1`, `xs:maxLength=1`) at offset `42` of a [`TrackMessage`].
///
/// # Normative References
/// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162) — Text string representation (`ascii`)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — `xs:enumeration` facet
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrackPointType {
    /// Initial track origin / start point (wire byte `'S'`, `0x53`).
    Start,
    /// Intermediate route / track waypoint (wire byte `'W'`, `0x57`).
    Waypoint,
    /// Terminal track / route end point (wire byte `'E'`, `0x45`).
    End,
}

impl TrackPointType {
    /// Converts a single ASCII wire byte into a [`TrackPointType`].
    ///
    /// # Arguments
    /// * `b` - Raw ASCII byte at offset `42` of a track message.
    ///
    /// # Returns
    /// The matching [`TrackPointType`] variant.
    ///
    /// # Errors
    /// Returns [`NativeCodecError::InvalidPointType`] if `b` is not `'S'`, `'W'`, or `'E'`.
    ///
    /// # Normative References
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — String enumeration values
    pub const fn from_byte(b: u8) -> Result<Self, NativeCodecError> {
        match b {
            b'S' => Ok(Self::Start),
            b'W' => Ok(Self::Waypoint),
            b'E' => Ok(Self::End),
            _ => Err(NativeCodecError::InvalidPointType { byte: b }),
        }
    }

    /// Returns the 1-byte ASCII wire representation of this [`TrackPointType`].
    ///
    /// # Returns
    /// `b'S'`, `b'W'`, or `b'E'`.
    #[must_use]
    pub const fn to_byte(self) -> u8 {
        match self {
            Self::Start => b'S',
            Self::Waypoint => b'W',
            Self::End => b'E',
        }
    }
}

/// Track point measurement quality (`fakeTDL:trackPointQuality`).
///
/// Encoded on the wire as a 1-byte ASCII character at offset `43` of a
/// [`TrackMessage`]. Distinguishes sensor-observed coordinates from extrapolated
/// or dead-reckoned positions.
///
/// # Normative References
/// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162) — Text string representation (`ascii`)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — `xs:enumeration` facet
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrackPointQuality {
    /// Estimated or extrapolated track position (wire byte `'E'`, `0x45`).
    Estimated,
    /// Actual / sensor-observed track position (wire byte `'A'`, `0x41`).
    Actual,
}

impl TrackPointQuality {
    /// Converts a single ASCII wire byte into a [`TrackPointQuality`].
    ///
    /// # Arguments
    /// * `b` - Raw ASCII byte at offset `43` of a track message.
    ///
    /// # Returns
    /// The matching [`TrackPointQuality`] variant.
    ///
    /// # Errors
    /// Returns [`NativeCodecError::InvalidQuality`] if `b` is not `'E'` or `'A'`.
    pub const fn from_byte(b: u8) -> Result<Self, NativeCodecError> {
        match b {
            b'E' => Ok(Self::Estimated),
            b'A' => Ok(Self::Actual),
            _ => Err(NativeCodecError::InvalidQuality { byte: b }),
        }
    }

    /// Returns the 1-byte ASCII wire representation of this [`TrackPointQuality`].
    ///
    /// # Returns
    /// `b'E'` or `b'A'`.
    #[must_use]
    pub const fn to_byte(self) -> u8 {
        match self {
            Self::Estimated => b'E',
            Self::Actual => b'A',
        }
    }
}

/// Identification Friend or Foe (IFF) classification (`fakeTDL:IFF`).
///
/// Encoded on the wire as a 1-byte ASCII character at offset `22` of an
/// [`IdentityMessage`].
///
/// # Normative References
/// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162) — Text string representation (`ascii`)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — `xs:enumeration` facet
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Iff {
    /// Unidentified or pending classification (wire byte `'U'`, `0x55`).
    Unknown,
    /// Friendly entity (wire byte `'F'`, `0x46`).
    Friend,
    /// Hostile / enemy entity (wire byte `'E'`, `0x45`).
    Enemy,
}

impl Iff {
    /// Converts a single ASCII wire byte into an [`Iff`] classification.
    ///
    /// # Arguments
    /// * `b` - Raw ASCII byte at offset `22` of an identity message.
    ///
    /// # Returns
    /// The matching [`Iff`] variant.
    ///
    /// # Errors
    /// Returns [`NativeCodecError::InvalidIff`] if `b` is not `'U'`, `'F'`, or `'E'`.
    pub const fn from_byte(b: u8) -> Result<Self, NativeCodecError> {
        match b {
            b'U' => Ok(Self::Unknown),
            b'F' => Ok(Self::Friend),
            b'E' => Ok(Self::Enemy),
            _ => Err(NativeCodecError::InvalidIff { byte: b }),
        }
    }

    /// Returns the 1-byte ASCII wire representation of this [`Iff`] classification.
    ///
    /// # Returns
    /// `b'U'`, `b'F'`, or `b'E'`.
    #[must_use]
    pub const fn to_byte(self) -> u8 {
        match self {
            Self::Unknown => b'U',
            Self::Friend => b'F',
            Self::Enemy => b'E',
        }
    }
}

/// Tactical battle-space domain category (`fakeTDL:category`).
///
/// Encoded on the wire as a 1-byte ASCII character at offset `23` of an
/// [`IdentityMessage`].
///
/// # Normative References
/// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162) — Text string representation (`ascii`)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — `xs:enumeration` facet
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Category {
    /// Ground / land-based entity (wire byte `'L'`, `0x4C`).
    Land,
    /// Maritime surface vessel (wire byte `'S'`, `0x53`).
    Sea,
    /// Subsurface vessel / submarine (wire byte `'U'`, `0x55`).
    Subsurface,
    /// Airborne aircraft or rotorcraft (wire byte `'A'`, `0x41`).
    Air,
    /// Active munition such as a missile or torpedo (wire byte `'W'`, `0x57`).
    Weapon,
}

impl Category {
    /// Converts a single ASCII wire byte into a [`Category`].
    ///
    /// # Arguments
    /// * `b` - Raw ASCII byte at offset `23` of an identity message.
    ///
    /// # Returns
    /// The matching [`Category`] variant.
    ///
    /// # Errors
    /// Returns [`NativeCodecError::InvalidCategory`] if `b` is not `'L'`, `'S'`, `'U'`, `'A'`, or `'W'`.
    pub const fn from_byte(b: u8) -> Result<Self, NativeCodecError> {
        match b {
            b'L' => Ok(Self::Land),
            b'S' => Ok(Self::Sea),
            b'U' => Ok(Self::Subsurface),
            b'A' => Ok(Self::Air),
            b'W' => Ok(Self::Weapon),
            _ => Err(NativeCodecError::InvalidCategory { byte: b }),
        }
    }

    /// Returns the 1-byte ASCII wire representation of this [`Category`].
    ///
    /// # Returns
    /// `b'L'`, `b'S'`, `b'U'`, `b'A'`, or `b'W'`.
    #[must_use]
    pub const fn to_byte(self) -> u8 {
        match self {
            Self::Land => b'L',
            Self::Sea => b'S',
            Self::Subsurface => b'U',
            Self::Air => b'A',
            Self::Weapon => b'W',
        }
    }
}

/// FakeTDL Track Message (`fakeTDL:trackMessageType`, initiator `'T'`).
///
/// Occupies a fixed [`MESSAGE_LEN`] (64) bytes on the wire: 48 bytes of payload
/// fields across `everyMessageFields`, `ackRelated`, originator coordinates, and
/// target track kinematics, followed by 16 trailing bytes `[48..64)` padded with
/// [`FILL_BYTE`] (`'X'`).
///
/// # Normative References
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) — Initiator `'T'`
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) — Big-endian binary integers
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) — IEEE-754 floating-point fields
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) — Trailing `dfdl:fillByte` padding
#[derive(Debug, Clone, PartialEq)]
pub struct TrackMessage {
    /// 5-character ASCII originating unit identifier (`[1..6)`, pattern `[A-Z0-9]{2}[0-9]{3}`).
    pub source: [u8; 5],
    /// Transmission timestamp in UTC (`[6..9)`, 3-byte BCD `hhmmss`).
    pub send_time: TimeOfDay,
    /// Acknowledgment requested flag (`[9]`, `0` = false, non-zero/`1` = true).
    pub must_ack: bool,
    /// Originating message sequence identifier (`[10..14)`, big-endian `u32`, facet `0..=99999`).
    pub message_id: u32,
    /// Latitude of message originator in decimal degrees (`[14..18)`, big-endian IEEE `f32`, `-90.0..=90.0`).
    pub source_lat: f32,
    /// Longitude of message originator in decimal degrees (`[18..22)`, big-endian IEEE `f32`, `-180.0..=180.0`).
    pub source_lon: f32,
    /// Elevation of message originator in units of 25 feet MSL (`[22..24)`, big-endian `i16`, `-1000..=32000`).
    pub source_elev: i16,
    /// 5-character ASCII track identifier (`[24..29)`, pattern `[A-Z0-9]{2}[0-9]{3}`).
    pub track_num: [u8; 5],
    /// Track observation timestamp in UTC (`[29..32)`, 3-byte BCD `hhmmss`).
    pub time: TimeOfDay,
    /// Latitude of tracked entity in decimal degrees (`[32..36)`, big-endian IEEE `f32`, `-90.0..=90.0`).
    pub lat: f32,
    /// Longitude of tracked entity in decimal degrees (`[36..40)`, big-endian IEEE `f32`, `-180.0..=180.0`).
    pub lon: f32,
    /// Elevation of tracked entity in units of 25 feet MSL (`[40..42)`, big-endian `i16`, `-1000..=32000`).
    pub elev: i16,
    /// Track point geometry classification (`[42]`, `'S'`, `'W'`, or `'E'`).
    pub point_type: TrackPointType,
    /// Track measurement confidence/quality (`[43]`, `'E'` or `'A'`).
    pub quality: TrackPointQuality,
    /// Track heading in integer degrees clockwise from true north (`[44..46)`, big-endian `u16`, `0..=359`).
    pub course: u16,
    /// Track speed in data-miles per hour where 1 data-mile = 6000 ft (`[46..48)`, big-endian `u16`, `0..=2000`).
    pub speed: u16,
}

impl TrackMessage {
    /// Decodes a [`TrackMessage`] from a fixed 64-byte slice.
    ///
    /// Checks the `'T'` initiator, converts BCD timestamps and typed enumerations,
    /// and unpacks all big-endian numeric fields. Trailing fill bytes `[48..64)` are
    /// ignored on decode (matching `dfdl:lengthKind="explicit"` message framing).
    ///
    /// # Arguments
    /// * `bytes` - Exactly [`MESSAGE_LEN`] (64) bytes of big-endian FakeTDL wire data.
    ///
    /// # Returns
    /// A populated [`TrackMessage`] with domain-typed timestamps and enumerations.
    ///
    /// # Errors
    /// Returns:
    /// - [`NativeCodecError::UnknownMessageType`] if `bytes[0] != b'T'`.
    /// - [`NativeCodecError::InvalidBcd`] if `send_time` or `time` contains a nibble `> 9`.
    /// - [`NativeCodecError::InvalidPointType`] if `bytes[42]` is not `'S'`, `'W'`, or `'E'`.
    /// - [`NativeCodecError::InvalidQuality`] if `bytes[43]` is not `'E'` or `'A'`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — BCD timestamp decoding
    /// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) — IEEE-754 big-endian float bits
    pub fn decode(bytes: &[u8; MESSAGE_LEN]) -> Result<Self, NativeCodecError> {
        // Guard: dispatch initiator byte must match 'T' (ASCII 0x54).
        if bytes[0] != b'T' {
            return Err(NativeCodecError::UnknownMessageType { byte: bytes[0] });
        }

        // Parse common `everyMessageFields` group: 5-byte unitNumber + 3-byte BCD sendTime.
        let mut source = [0u8; 5];
        source.copy_from_slice(&bytes[1..6]);

        let send_time = TimeOfDay::from_bcd(&[bytes[6], bytes[7], bytes[8]])?;
        // Parse `ackRelated` group: 1-byte boolean (0 = false, non-zero = true) + u32 messageID.
        let must_ack = bytes[9] != 0;

        let mut b4 = [0u8; 4];
        let mut b2 = [0u8; 2];

        b4.copy_from_slice(&bytes[10..14]);
        let message_id = u32::from_be_bytes(b4);

        // Unpack originator 3D geodetic position (IEEE-754 BE floats + 25-ft MSL elevation).
        b4.copy_from_slice(&bytes[14..18]);
        let source_lat = f32::from_bits(u32::from_be_bytes(b4));

        b4.copy_from_slice(&bytes[18..22]);
        let source_lon = f32::from_bits(u32::from_be_bytes(b4));

        b2.copy_from_slice(&bytes[22..24]);
        let source_elev = i16::from_be_bytes(b2);

        // Unpack target track identifier, observation timestamp, and 3D position.
        let mut track_num = [0u8; 5];
        track_num.copy_from_slice(&bytes[24..29]);

        let time = TimeOfDay::from_bcd(&[bytes[29], bytes[30], bytes[31]])?;

        b4.copy_from_slice(&bytes[32..36]);
        let lat = f32::from_bits(u32::from_be_bytes(b4));

        b4.copy_from_slice(&bytes[36..40]);
        let lon = f32::from_bits(u32::from_be_bytes(b4));

        b2.copy_from_slice(&bytes[40..42]);
        let elev = i16::from_be_bytes(b2);

        // Validate 1-byte ASCII enum discriminators and unpack course/speed kinematics.
        let point_type = TrackPointType::from_byte(bytes[42])?;
        let quality = TrackPointQuality::from_byte(bytes[43])?;

        b2.copy_from_slice(&bytes[44..46]);
        let course = u16::from_be_bytes(b2);

        b2.copy_from_slice(&bytes[46..48]);
        let speed = u16::from_be_bytes(b2);

        Ok(Self {
            source,
            send_time,
            must_ack,
            message_id,
            source_lat,
            source_lon,
            source_elev,
            track_num,
            time,
            lat,
            lon,
            elev,
            point_type,
            quality,
            course,
            speed,
        })
    }

    /// Serializes this [`TrackMessage`] into a newly allocated stack 64-byte frame.
    ///
    /// Pre-fills the frame with [`FILL_BYTE`] (`'X'`) and delegates to [`TrackMessage::encode_into`].
    ///
    /// # Returns
    /// A 64-byte wire frame with `'T'` initiator, big-endian payload, and 16 `'X'` fill bytes.
    #[must_use]
    pub fn encode(&self) -> [u8; MESSAGE_LEN] {
        let mut buf = [FILL_BYTE; MESSAGE_LEN];
        self.encode_into(&mut buf);
        buf
    }

    /// Serializes this [`TrackMessage`] directly into the caller-provided 64-byte buffer.
    ///
    /// Overwrites all 64 bytes (`[0..48)` payload + `[48..64)` [`FILL_BYTE`] padding),
    /// allowing zero-allocation reuse across tight encoding loops.
    ///
    /// # Arguments
    /// * `buf` - Mutable 64-byte destination frame buffer.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) — `dfdl:fillByte="X"` frame padding
    pub fn encode_into(&self, buf: &mut [u8; MESSAGE_LEN]) {
        // Emit initiator and common header (`everyMessageFields` + `ackRelated`).
        buf[0] = b'T';
        buf[1..6].copy_from_slice(&self.source);
        let st_bcd = self.send_time.to_bcd();
        buf[6..9].copy_from_slice(&st_bcd);
        buf[9] = u8::from(self.must_ack);
        buf[10..14].copy_from_slice(&self.message_id.to_be_bytes());
        // Emit originator coordinates in big-endian IEEE-754 / i16 format.
        buf[14..18].copy_from_slice(&self.source_lat.to_bits().to_be_bytes());
        buf[18..22].copy_from_slice(&self.source_lon.to_bits().to_be_bytes());
        buf[22..24].copy_from_slice(&self.source_elev.to_be_bytes());
        // Emit target track identity, BCD observation time, coordinates, and kinematics.
        buf[24..29].copy_from_slice(&self.track_num);
        let t_bcd = self.time.to_bcd();
        buf[29..32].copy_from_slice(&t_bcd);
        buf[32..36].copy_from_slice(&self.lat.to_bits().to_be_bytes());
        buf[36..40].copy_from_slice(&self.lon.to_bits().to_be_bytes());
        buf[40..42].copy_from_slice(&self.elev.to_be_bytes());
        buf[42] = self.point_type.to_byte();
        buf[43] = self.quality.to_byte();
        buf[44..46].copy_from_slice(&self.course.to_be_bytes());
        buf[46..48].copy_from_slice(&self.speed.to_be_bytes());
        // Remaining 16 bytes (48..64) are filled with FILL_BYTE ('X')
        buf[48..64].fill(FILL_BYTE);
    }
}

/// Raw, schema-symmetrical native Rust representation of FakeTDL Track Message.
///
/// Corresponds 1:1 with the DFDL schema field layout without domain-level
/// transformations (such as BCD arithmetic, `bool` normalization, or typed enum
/// parsing). Performs identical verification to the JIT compiler: initiator byte
/// validation (`b'T'`) and static 64-byte buffer bounds checks, enabling
/// apples-to-apples throughput comparison against JIT-compiled DFDL plans.
///
/// # Normative References
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Fixed 64-byte framing
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) — Big-endian scalar fields
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) — IEEE-754 float representation
#[derive(Debug, Clone, PartialEq)]
pub struct RawTrackMessage {
    /// 5-character ASCII originating unit number (`[1..6)`).
    pub source: [u8; 5],
    /// Raw 3-byte BCD transmission timestamp without nibble validation (`[6..9)`).
    pub send_time: [u8; 3],
    /// Raw acknowledgment requested byte (`[9]`, typically `0` or `1`).
    pub must_ack: u8,
    /// Originating message sequence identifier (`[10..14)`, big-endian `u32`).
    pub message_id: u32,
    /// Latitude of message originator in degrees (`[14..18)`, `-90.0..=+90.0`).
    pub source_lat: f32,
    /// Longitude of message originator in degrees (`[18..22)`, `-180.0..=+180.0`).
    pub source_lon: f32,
    /// Elevation of message originator in units of 25 feet MSL (`[22..24)`).
    pub source_elev: i16,
    /// 5-character ASCII track identifier (`[24..29)`).
    pub track_num: [u8; 5],
    /// Raw 3-byte BCD observation timestamp without nibble validation (`[29..32)`).
    pub time: [u8; 3],
    /// Latitude of track in degrees (`[32..36)`, `-90.0..=+90.0`).
    pub lat: f32,
    /// Longitude of track in degrees (`[36..40)`, `-180.0..=+180.0`).
    pub lon: f32,
    /// Elevation of track in units of 25 feet MSL (`[40..42)`).
    pub elev: i16,
    /// Raw ASCII track point geometry classification byte (`[42]`, `'S'`, `'W'`, or `'E'`).
    pub point_type: u8,
    /// Raw ASCII track measurement quality byte (`[43]`, `'E'` or `'A'`).
    pub quality: u8,
    /// Track heading in integer degrees (`[44..46)`, `0..=359`).
    pub course: u16,
    /// Track speed in data-miles per hour (`[46..48)`, `0..=2000`).
    pub speed: u16,
}

impl RawTrackMessage {
    /// Decodes a [`RawTrackMessage`] from a 64-byte array slice.
    ///
    /// Validates the message initiator byte `b'T'` and unpacks all 16 fields with big-endian
    /// conversions matching the exact operations performed by the JIT compiler. Skips BCD
    /// nibble decoding and enum validation so benchmark deltas isolate framework overhead.
    ///
    /// # Arguments
    /// * `bytes` - Exactly [`MESSAGE_LEN`] (64) bytes of big-endian FakeTDL wire data.
    ///
    /// # Returns
    /// A [`RawTrackMessage`] holding raw bytes for BCD/enum fields and native big-endian scalars.
    ///
    /// # Errors
    /// Returns [`NativeCodecError::UnknownMessageType`] if `bytes[0] != b'T'`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) — Initiator `'T'` validation
    pub fn decode(bytes: &[u8; MESSAGE_LEN]) -> Result<Self, NativeCodecError> {
        // Verify the Track initiator byte before reading fixed-offset fields.
        if bytes[0] != b'T' {
            return Err(NativeCodecError::UnknownMessageType { byte: bytes[0] });
        }

        // Copy raw fixed-length byte arrays for `source`, `sendTime`, and `mustAck`.
        let mut source = [0u8; 5];
        source.copy_from_slice(&bytes[1..6]);

        let mut send_time = [0u8; 3];
        send_time.copy_from_slice(&bytes[6..9]);

        let must_ack = bytes[9];

        let mut b4 = [0u8; 4];
        let mut b2 = [0u8; 2];

        // Unpack `messageID` and originator coordinates via explicit big-endian bit conversion.
        b4.copy_from_slice(&bytes[10..14]);
        let message_id = u32::from_be_bytes(b4);

        b4.copy_from_slice(&bytes[14..18]);
        let source_lat = f32::from_bits(u32::from_be_bytes(b4));

        b4.copy_from_slice(&bytes[18..22]);
        let source_lon = f32::from_bits(u32::from_be_bytes(b4));

        b2.copy_from_slice(&bytes[22..24]);
        let source_elev = i16::from_be_bytes(b2);

        // Copy raw track number and raw BCD observation time bytes.
        let mut track_num = [0u8; 5];
        track_num.copy_from_slice(&bytes[24..29]);

        let mut time = [0u8; 3];
        time.copy_from_slice(&bytes[29..32]);

        // Unpack target coordinates, raw enum discriminators, and course/speed integers.
        b4.copy_from_slice(&bytes[32..36]);
        let lat = f32::from_bits(u32::from_be_bytes(b4));

        b4.copy_from_slice(&bytes[36..40]);
        let lon = f32::from_bits(u32::from_be_bytes(b4));

        b2.copy_from_slice(&bytes[40..42]);
        let elev = i16::from_be_bytes(b2);

        let point_type = bytes[42];
        let quality = bytes[43];

        b2.copy_from_slice(&bytes[44..46]);
        let course = u16::from_be_bytes(b2);

        b2.copy_from_slice(&bytes[46..48]);
        let speed = u16::from_be_bytes(b2);

        Ok(Self {
            source,
            send_time,
            must_ack,
            message_id,
            source_lat,
            source_lon,
            source_elev,
            track_num,
            time,
            lat,
            lon,
            elev,
            point_type,
            quality,
            course,
            speed,
        })
    }

    /// Serializes this [`RawTrackMessage`] directly into a 64-byte stack array.
    ///
    /// # Returns
    /// A 64-byte frame with `'T'` initiator, raw/big-endian fields, and 16 `'X'` fill bytes.
    #[must_use]
    pub fn encode(&self) -> [u8; MESSAGE_LEN] {
        let mut buf = [FILL_BYTE; MESSAGE_LEN];
        self.encode_into(&mut buf);
        buf
    }

    /// Serializes this [`RawTrackMessage`] directly into the provided 64-byte destination buffer.
    ///
    /// # Arguments
    /// * `buf` - Mutable 64-byte destination buffer overwritten in place (`[0..48)` payload, `[48..64)` `'X'`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) — `dfdl:fillByte="X"` padding
    pub fn encode_into(&self, buf: &mut [u8; MESSAGE_LEN]) {
        // Write initiator, raw header bytes, and big-endian originator coordinates.
        buf[0] = b'T';
        buf[1..6].copy_from_slice(&self.source);
        buf[6..9].copy_from_slice(&self.send_time);
        buf[9] = self.must_ack;
        buf[10..14].copy_from_slice(&self.message_id.to_be_bytes());
        buf[14..18].copy_from_slice(&self.source_lat.to_bits().to_be_bytes());
        buf[18..22].copy_from_slice(&self.source_lon.to_bits().to_be_bytes());
        buf[22..24].copy_from_slice(&self.source_elev.to_be_bytes());
        // Write track fields and trailing 16-byte fill region.
        buf[24..29].copy_from_slice(&self.track_num);
        buf[29..32].copy_from_slice(&self.time);
        buf[32..36].copy_from_slice(&self.lat.to_bits().to_be_bytes());
        buf[36..40].copy_from_slice(&self.lon.to_bits().to_be_bytes());
        buf[40..42].copy_from_slice(&self.elev.to_be_bytes());
        buf[42] = self.point_type;
        buf[43] = self.quality;
        buf[44..46].copy_from_slice(&self.course.to_be_bytes());
        buf[46..48].copy_from_slice(&self.speed.to_be_bytes());
        buf[48..64].fill(FILL_BYTE);
    }
}

/// FakeTDL Identity Message (`fakeTDL:identityMessageType`, initiator `'D'`).
///
/// Occupies all [`MESSAGE_LEN`] (64) bytes on the wire with zero trailing [`FILL_BYTE`]
/// padding: bytes `[0..26)` carry header and entity classification fields, and bytes
/// `[26..64)` hold the 38-byte ASCII `desc` field (`fakeTDL:identDescription`) padded
/// on the right with NUL (`0x00`, `dfdl:textStringPadCharacter="%#r00;"`).
///
/// # Normative References
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) — Initiator `'D'`
/// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162) — NUL-padded ASCII string (`textPadKind="padChar"`)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — BCD timestamps
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityMessage {
    /// 5-character ASCII originating unit identifier (`[1..6)`, pattern `[A-Z0-9]{2}[0-9]{3}`).
    pub source: [u8; 5],
    /// Transmission timestamp in UTC (`[6..9)`, 3-byte BCD `hhmmss`).
    pub send_time: TimeOfDay,
    /// Acknowledgment requested flag (`[9]`, `0` = false, non-zero/`1` = true).
    pub must_ack: bool,
    /// Originating message sequence identifier (`[10..14)`, big-endian `u32`, facet `0..=99999`).
    pub message_id: u32,
    /// 5-character ASCII track identifier (`[14..19)`, pattern `[A-Z0-9]{2}[0-9]{3}`).
    pub track_num: [u8; 5],
    /// Track observation timestamp in UTC (`[19..22)`, 3-byte BCD `hhmmss`).
    pub time: TimeOfDay,
    /// Identification Friend or Foe classification (`[22]`, `'U'`, `'F'`, or `'E'`).
    pub iff: Iff,
    /// Tactical entity category (`[23]`, `'L'`, `'S'`, `'U'`, `'A'`, or `'W'`).
    pub cat: Category,
    /// Entity type detail code (`[24..26)`, big-endian `u16`, enumerated in `fakeTDL-enum-entityTypeDetail.dfdl.xsd`).
    pub entity_type: u16,
    /// 38-byte ASCII entity description (`[26..64)`), right-padded with NUL (`0x00`).
    pub desc: [u8; 38],
}

impl IdentityMessage {
    /// Decodes an [`IdentityMessage`] from a fixed 64-byte slice.
    ///
    /// Validates the `'D'` initiator, decodes both BCD timestamps, resolves the
    /// `Iff` and `Category` ASCII enums, and copies the 38-byte NUL-padded description.
    ///
    /// # Arguments
    /// * `bytes` - Exactly [`MESSAGE_LEN`] (64) bytes of big-endian FakeTDL wire data.
    ///
    /// # Returns
    /// A populated [`IdentityMessage`].
    ///
    /// # Errors
    /// Returns:
    /// - [`NativeCodecError::UnknownMessageType`] if `bytes[0] != b'D'`.
    /// - [`NativeCodecError::InvalidBcd`] if `send_time` or `time` contains a nibble `> 9`.
    /// - [`NativeCodecError::InvalidIff`] if `bytes[22]` is not `'U'`, `'F'`, or `'E'`.
    /// - [`NativeCodecError::InvalidCategory`] if `bytes[23]` is not `'L'`, `'S'`, `'U'`, `'A'`, or `'W'`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162) — Fixed-length ASCII `identDescription`
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) — BCD timestamp decoding
    pub fn decode(bytes: &[u8; MESSAGE_LEN]) -> Result<Self, NativeCodecError> {
        // Guard: dispatch initiator byte must match 'D' (ASCII 0x44).
        if bytes[0] != b'D' {
            return Err(NativeCodecError::UnknownMessageType { byte: bytes[0] });
        }

        // Parse common `everyMessageFields` and `ackRelated` groups (`[1..14)`).
        let mut source = [0u8; 5];
        source.copy_from_slice(&bytes[1..6]);

        let send_time = TimeOfDay::from_bcd(&[bytes[6], bytes[7], bytes[8]])?;
        let must_ack = bytes[9] != 0;

        let mut b4 = [0u8; 4];
        let mut b2 = [0u8; 2];

        b4.copy_from_slice(&bytes[10..14]);
        let message_id = u32::from_be_bytes(b4);

        // Parse target track identifier and BCD observation timestamp (`[14..22)`).
        let mut track_num = [0u8; 5];
        track_num.copy_from_slice(&bytes[14..19]);

        let time = TimeOfDay::from_bcd(&[bytes[19], bytes[20], bytes[21]])?;

        // Validate 1-byte IFF and Category enums and unpack `entityTypeDetail` (`[22..26)`).
        let iff = Iff::from_byte(bytes[22])?;
        let cat = Category::from_byte(bytes[23])?;

        b2.copy_from_slice(&bytes[24..26]);
        let entity_type = u16::from_be_bytes(b2);

        // Copy the remaining 38-byte NUL-padded ASCII description (`[26..64)`).
        let mut desc = [0u8; 38];
        desc.copy_from_slice(&bytes[26..64]);

        Ok(Self {
            source,
            send_time,
            must_ack,
            message_id,
            track_num,
            time,
            iff,
            cat,
            entity_type,
            desc,
        })
    }

    /// Serializes this [`IdentityMessage`] into a newly allocated stack 64-byte frame.
    ///
    /// Uses `0u8` buffer initialization because `encode_into` overwrites every byte
    /// (`[0..26)` header/body + `[26..64)` `desc`).
    ///
    /// # Returns
    /// A 64-byte wire frame starting with `b'D'`.
    #[must_use]
    pub fn encode(&self) -> [u8; MESSAGE_LEN] {
        let mut buf = [0u8; MESSAGE_LEN];
        self.encode_into(&mut buf);
        buf
    }

    /// Serializes this [`IdentityMessage`] directly into the caller-provided 64-byte buffer.
    ///
    /// # Arguments
    /// * `buf` - Mutable 64-byte destination frame buffer completely overwritten on return.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162) — Fixed-length ASCII description
    pub fn encode_into(&self, buf: &mut [u8; MESSAGE_LEN]) {
        // Emit initiator, `everyMessageFields`, and `ackRelated` (`[0..14)`).
        buf[0] = b'D';
        buf[1..6].copy_from_slice(&self.source);
        let st_bcd = self.send_time.to_bcd();
        buf[6..9].copy_from_slice(&st_bcd);
        buf[9] = u8::from(self.must_ack);
        buf[10..14].copy_from_slice(&self.message_id.to_be_bytes());
        // Emit track identity, BCD timestamp, enum tags, entity type, and 38-byte description.
        buf[14..19].copy_from_slice(&self.track_num);
        let t_bcd = self.time.to_bcd();
        buf[19..22].copy_from_slice(&t_bcd);
        buf[22] = self.iff.to_byte();
        buf[23] = self.cat.to_byte();
        buf[24..26].copy_from_slice(&self.entity_type.to_be_bytes());
        buf[26..64].copy_from_slice(&self.desc);
    }
}

/// FakeTDL Acknowledgment Message (`fakeTDL:ackMessageType`, initiator `'A'`).
///
/// Occupies a fixed [`MESSAGE_LEN`] (64) bytes on the wire. Unlike Track and Identity
/// messages, Ack messages omit `ackRelated` (`mustAck` / `messageID`) and carry a
/// 5-byte destination unit followed by a length-prefixed array of `1..=12` 4-byte
/// `u32` message IDs (`14` header bytes + `2` count bytes + up to `48` item bytes = `64`).
/// Unused trailing bytes after `items` are padded with [`FILL_BYTE`] (`'X'`).
///
/// # Normative References
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) — Initiator `'A'`
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) — Expression-counted array (`occursCountKind="expression"`)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — Calculated count (`dfdl:outputValueCalc`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AckMessage {
    /// 5-character ASCII originating unit identifier (`[1..6)`, pattern `[A-Z0-9]{2}[0-9]{3}`).
    pub source: [u8; 5],
    /// Transmission timestamp in UTC (`[6..9)`, 3-byte BCD `hhmmss`).
    pub send_time: TimeOfDay,
    /// 5-character ASCII destination unit identifier (`[9..14)`, pattern `[A-Z0-9]{2}[0-9]{3}`).
    pub dest: [u8; 5],
    /// Acknowledged message sequence identifiers (`[16..16 + 4*count)`, `1..=12` big-endian `u32` items).
    pub items: Vec<u32>,
}

impl AckMessage {
    /// Decodes an [`AckMessage`] from a fixed 64-byte slice.
    ///
    /// Reads the `count` (`u16` BE at `[14..16)`), verifies `1 <= count <= 12` so that
    /// `16 + 4 * count <= 64`, and decodes each big-endian `u32` item. Remaining frame
    /// bytes after `items` are ignored on decode.
    ///
    /// # Arguments
    /// * `bytes` - Exactly [`MESSAGE_LEN`] (64) bytes of big-endian FakeTDL wire data.
    ///
    /// # Returns
    /// A populated [`AckMessage`] containing `1..=12` acknowledged message IDs.
    ///
    /// # Errors
    /// Returns:
    /// - [`NativeCodecError::UnknownMessageType`] if `bytes[0] != b'A'`.
    /// - [`NativeCodecError::InvalidBcd`] if `send_time` contains a nibble `> 9`.
    /// - [`NativeCodecError::InvalidAckCount`] if `count` is `0` or `> 12`.
    /// - [`NativeCodecError::UnexpectedEof`] if slice bounds check fails unexpectedly.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) — `dfdl:occursCount="{ ../count }"`
    pub fn decode(bytes: &[u8; MESSAGE_LEN]) -> Result<Self, NativeCodecError> {
        // Guard: dispatch initiator byte must match 'A' (ASCII 0x41).
        if bytes[0] != b'A' {
            return Err(NativeCodecError::UnknownMessageType { byte: bytes[0] });
        }

        // Parse `everyMessageFields` (`[1..9)`) and destination `unitNumber` (`[9..14)`).
        let mut source = [0u8; 5];
        source.copy_from_slice(&bytes[1..6]);

        let send_time = TimeOfDay::from_bcd(&[bytes[6], bytes[7], bytes[8]])?;

        let mut dest = [0u8; 5];
        dest.copy_from_slice(&bytes[9..14]);

        // Unpack `ackID/count` (`u16` BE) and enforce the schema cardinality invariant 1..=12.
        let mut b2 = [0u8; 2];
        b2.copy_from_slice(&bytes[14..16]);
        let count = u16::from_be_bytes(b2);

        if !(1..=12).contains(&count) {
            return Err(NativeCodecError::InvalidAckCount { count });
        }

        // Decode `count` 4-byte message IDs starting at byte offset 16 (max offset 16 + 4*12 = 64).
        let mut items = Vec::with_capacity(count as usize);
        let mut offset = 16usize;
        let mut b4 = [0u8; 4];
        for _ in 0..count {
            let end = offset.saturating_add(4);
            let item_slice = bytes
                .get(offset..end)
                .ok_or(NativeCodecError::UnexpectedEof {
                    expected: end,
                    actual: bytes.len(),
                })?;
            b4.copy_from_slice(item_slice);
            items.push(u32::from_be_bytes(b4));
            offset = end;
        }

        Ok(Self {
            source,
            send_time,
            dest,
            items,
        })
    }

    /// Serializes this [`AckMessage`] into a newly allocated stack 64-byte frame.
    ///
    /// Pre-fills the frame with [`FILL_BYTE`] (`'X'`) and delegates to [`AckMessage::encode_into`].
    ///
    /// # Returns
    /// A 64-byte wire frame with `'A'` initiator, header, up to 12 items, and `'X'` tail padding.
    #[must_use]
    pub fn encode(&self) -> [u8; MESSAGE_LEN] {
        let mut buf = [FILL_BYTE; MESSAGE_LEN];
        self.encode_into(&mut buf);
        buf
    }

    /// Serializes this [`AckMessage`] directly into the caller-provided 64-byte buffer.
    ///
    /// Clamps `self.items` to at most 12 entries (`min(12)`) to preserve the 64-byte
    /// frame invariant, writes the big-endian `u16` count (`dfdl:outputValueCalc` equivalent),
    /// and fills all remaining bytes up to index `64` with [`FILL_BYTE`] (`'X'`).
    ///
    /// # Arguments
    /// * `buf` - Mutable 64-byte destination frame buffer.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) — `dfdl:fillByte="X"` trailing padding
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — `dfdl:outputValueCalc` count emission
    pub fn encode_into(&self, buf: &mut [u8; MESSAGE_LEN]) {
        // Emit initiator, `everyMessageFields`, and destination unit (`[0..14)`).
        buf[0] = b'A';
        buf[1..6].copy_from_slice(&self.source);
        let st_bcd = self.send_time.to_bcd();
        buf[6..9].copy_from_slice(&st_bcd);
        buf[9..14].copy_from_slice(&self.dest);

        // Clamp item count to 12 so payload never exceeds the 48-byte `[16..64)` item region.
        let count = self.items.len().min(12) as u16;
        buf[14..16].copy_from_slice(&count.to_be_bytes());

        // Emit up to 12 big-endian u32 message IDs sequentially from offset 16.
        let mut offset = 16usize;
        for &item in self.items.iter().take(12) {
            let end = offset.saturating_add(4);
            if let Some(slot) = buf.get_mut(offset..end) {
                slot.copy_from_slice(&item.to_be_bytes());
            }
            offset = end;
        }

        // Remaining bytes up to 64 are filled with FILL_BYTE ('X')
        if let Some(padding) = buf.get_mut(offset..64) {
            padding.fill(FILL_BYTE);
        }
    }
}

/// Discriminated sum type over the 3 FakeTDL message kinds (`fakeTDL:fakeTDLType`).
///
/// Mirrors the constant-time `dfdl:choiceDispatchKey` dispatch in
/// `fakeTDLType.dfdl.xsd`, which peeks byte `0` (`dfdlx:lookAhead(0, 8)`) and
/// branches on ASCII codepoints `84` (`'T'`), `68` (`'D'`), or `65` (`'A'`).
///
/// # Normative References
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) — `dfdl:choiceDispatchKey` and `dfdl:choiceBranchKey`
#[derive(Debug, Clone, PartialEq)]
pub enum FakeTdlMessage {
    /// Tactical track report (`'T'`, `choiceBranchKey="84"`).
    Track(TrackMessage),
    /// Tactical entity identification report (`'D'`, `choiceBranchKey="68"`).
    Identity(IdentityMessage),
    /// Tactical acknowledgement report (`'A'`, `choiceBranchKey="65"`).
    Ack(AckMessage),
}

impl FakeTdlMessage {
    /// Decodes a single 64-byte FakeTDL message from the prefix of `bytes`.
    ///
    /// Requires `bytes.len() >= MESSAGE_LEN` (64), copies the first 64 bytes onto
    /// the stack, and dispatches on `chunk[0]` (`'T'`, `'D'`, or `'A'`). Any bytes
    /// beyond index `64` in `bytes` are ignored; use [`FakeTdlFile::decode`] to
    /// consume an entire multi-message stream.
    ///
    /// # Arguments
    /// * `bytes` - Input byte slice containing at least 64 bytes.
    ///
    /// # Returns
    /// The decoded [`FakeTdlMessage`] variant.
    ///
    /// # Errors
    /// Returns:
    /// - [`NativeCodecError::UnexpectedEof`] if `bytes.len() < 64`.
    /// - [`NativeCodecError::UnknownMessageType`] if `bytes[0]` is not `'T'`, `'D'`, or `'A'`.
    /// - Field-level [`NativeCodecError`] variants from the dispatched message decoder.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) — Choice dispatch on initiator byte
    pub fn decode(bytes: &[u8]) -> Result<Self, NativeCodecError> {
        // Ensure at least one full 64-byte frame is available before slicing.
        if bytes.len() < MESSAGE_LEN {
            return Err(NativeCodecError::UnexpectedEof {
                expected: MESSAGE_LEN,
                actual: bytes.len(),
            });
        }

        // Copy the fixed 64-byte frame into a stack array to enable bounds-checked decoding.
        let chunk_slice = bytes
            .get(..MESSAGE_LEN)
            .ok_or(NativeCodecError::UnexpectedEof {
                expected: MESSAGE_LEN,
                actual: bytes.len(),
            })?;

        let mut chunk = [0u8; MESSAGE_LEN];
        chunk.copy_from_slice(chunk_slice);

        // Constant-time branch dispatch matching `dfdlx:lookAhead(0, 8)` in fakeTDLType.dfdl.xsd.
        match chunk[0] {
            b'T' => Ok(Self::Track(TrackMessage::decode(&chunk)?)),
            b'D' => Ok(Self::Identity(IdentityMessage::decode(&chunk)?)),
            b'A' => Ok(Self::Ack(AckMessage::decode(&chunk)?)),
            other => Err(NativeCodecError::UnknownMessageType { byte: other }),
        }
    }

    /// Serializes this message into a newly allocated 64-byte array.
    ///
    /// # Returns
    /// A 64-byte wire frame formatted according to the active variant.
    #[must_use]
    pub fn encode(&self) -> [u8; MESSAGE_LEN] {
        match self {
            Self::Track(msg) => msg.encode(),
            Self::Identity(msg) => msg.encode(),
            Self::Ack(msg) => msg.encode(),
        }
    }

    /// Serializes this message directly into the caller-provided 64-byte destination buffer.
    ///
    /// # Arguments
    /// * `buf` - Mutable 64-byte destination buffer overwritten in place.
    pub fn encode_into(&self, buf: &mut [u8; MESSAGE_LEN]) {
        match self {
            Self::Track(msg) => msg.encode_into(buf),
            Self::Identity(msg) => msg.encode_into(buf),
            Self::Ack(msg) => msg.encode_into(buf),
        }
    }
}

/// Represents a FakeTDL multi-message file (`fakeTDLFile`).
///
/// Models the root element `fakeTDLFile` from `fakeTDL.dfdl.xsd`, which contains an
/// unbounded sequence of 64-byte `fakeTDL` messages (`dfdl:occursCountKind="implicit"`,
/// `maxOccurs="unbounded"`) that must consume the entire input byte stream with no
/// trailing partial frame.
///
/// # Normative References
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Fixed 64-byte element framing
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) — Unbounded implicit array occurrence
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FakeTdlFile {
    /// Ordered sequence of decoded 64-byte FakeTDL messages in the file.
    pub messages: Vec<FakeTdlMessage>,
}

impl FakeTdlFile {
    /// Creates a new empty [`FakeTdlFile`] with zero messages.
    ///
    /// # Returns
    /// An empty [`FakeTdlFile`] without heap allocation.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            messages: Vec::new(),
        }
    }

    /// Decodes all contiguous 64-byte FakeTDL messages from a complete file byte slice.
    ///
    /// Empty input yields an empty [`FakeTdlFile`]. Non-empty input must have a byte
    /// length that is an exact multiple of [`MESSAGE_LEN`] (64); any trailing partial
    /// frame causes [`NativeCodecError::UnexpectedEof`] rather than silent truncation.
    ///
    /// # Arguments
    /// * `bytes` - Complete binary file payload containing zero or more 64-byte frames.
    ///
    /// # Returns
    /// A [`FakeTdlFile`] containing all decoded messages in wire order.
    ///
    /// # Errors
    /// Returns:
    /// - [`NativeCodecError::UnexpectedEof`] if `bytes.len() % 64 != 0` (`expected: 64`, `actual: remainder.len()`).
    /// - [`NativeCodecError::UnknownMessageType`] or field errors if any 64-byte frame is malformed.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) — Whole-file `maxOccurs="unbounded"` consumption
    pub fn decode(bytes: &[u8]) -> Result<Self, NativeCodecError> {
        // Fast path: empty byte stream represents a valid 0-message file.
        if bytes.is_empty() {
            return Ok(Self::new());
        }

        // Partition input into exact 64-byte frames; reject any trailing partial frame.
        let (chunks, remainder) = bytes.as_chunks::<MESSAGE_LEN>();
        if !remainder.is_empty() {
            return Err(NativeCodecError::UnexpectedEof {
                expected: MESSAGE_LEN,
                actual: remainder.len(),
            });
        }

        // Pre-allocate exact frame count and decode each 64-byte chunk via initiator dispatch.
        let mut messages = Vec::with_capacity(chunks.len());
        for chunk in chunks {
            let msg = match chunk[0] {
                b'T' => FakeTdlMessage::Track(TrackMessage::decode(chunk)?),
                b'D' => FakeTdlMessage::Identity(IdentityMessage::decode(chunk)?),
                b'A' => FakeTdlMessage::Ack(AckMessage::decode(chunk)?),
                other => return Err(NativeCodecError::UnknownMessageType { byte: other }),
            };
            messages.push(msg);
        }

        Ok(Self { messages })
    }

    /// Serializes all contained messages into a contiguous binary byte vector.
    ///
    /// Pre-allocates `messages.len() * 64` bytes (with `saturating_mul` overflow guard)
    /// and emits each 64-byte frame sequentially.
    ///
    /// # Returns
    /// A `Vec<u8>` of length `self.messages.len() * 64` ready for wire transmission or comparison.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        // Guard buffer capacity computation against usize multiplication overflow.
        let capacity = self.messages.len().saturating_mul(MESSAGE_LEN);
        let mut out = Vec::with_capacity(capacity);
        for msg in &self.messages {
            out.extend_from_slice(&msg.encode());
        }
        out
    }
}
