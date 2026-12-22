//! PCAP (Packet Capture) file parser for extracting ASTERIX network datagrams.
//!
//! Provides zero-panic, bounds-checked decoding of standard libpcap capture files,
//! Ethernet frames, IPv4 packets, and UDP datagrams containing Eurocontrol ASTERIX
//! surveillance data blocks.
//!
//! # Architecture Role
//! In the `dfdl-example` pipeline, this module acts as the pre-DFDL transport
//! unwrapping layer: it strips libpcap container headers, link-layer framing,
//! and IPv4/UDP encapsulation to yield raw ASTERIX Data Blocks (`[CAT | LEN | Records]`)
//! suitable for downstream DFDL schema parsing.
//!
//! # Key Invariants
//! - **Zero-panic guarantees**: All integer decoding and slice indexing use checked
//!   arithmetic (`checked_add`, `checked_sub`, `checked_mul`) and fallible `.get(...)`
//!   accessors, returning `PcapError` rather than panicking on malformed captures.
//! - **Zero-copy payloads**: `PcapPacket` and `AsterixBlock` borrow slices directly
//!   from the caller's input buffer.
//! - **Endianness separation**: The PCAP global and per-packet headers honor the
//!   capture file's native byte order (`is_little_endian`), whereas Ethernet, IPv4,
//!   UDP, and ASTERIX headers always use network byte order (big-endian).
//! - **Padding removal**: UDP datagram length (`udp_len`) governs payload slicing so
//!   minimum-size 60-byte Ethernet padding does not leak into ASTERIX block framing.
//!
//! # Specification Conformance
//! Follows standard `libpcap` file format specifications (magic `0xa1b2c3d4` / `0xd4c3b2a1`,
//! and nanosecond variants `0xa1b23c4d` / `0x4d3cb2a1`), IEEE 802.3 Ethernet,
//! IETF RFC 791 (IPv4), and IETF RFC 768 (UDP).
//!
//! # Normative References
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length Properties and Framing)
//! - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) (Byte Order)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Number Representation)
//! - [IETF PCAP Capture Format](https://www.ietf.org/archive/id/draft-gharris-opsawg-pcap-05.html)

use core::fmt;

/// Errors that can occur during PCAP container parsing and network packet extraction.
///
/// Each variant identifies the protocol layer (PCAP container, Ethernet, IPv4,
/// UDP, or ASTERIX framing) where validation failed, enabling callers to report
/// exact structural diagnostics without panicking.
///
/// # Normative References
/// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045) (Processing Errors and Malformed Data)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PcapError {
    /// Input byte slice ended before the minimum required header or record bytes.
    UnexpectedEof {
        /// Minimum byte offset or byte count required (in bytes, 0-based end index).
        expected: usize,
        /// Actual byte length available in the input slice (in bytes).
        actual: usize,
    },
    /// Unrecognized 32-bit PCAP magic number in bytes `0..4` of the global header.
    ///
    /// Carries the raw big-endian `u32` value read at offset `0` for diagnostics.
    InvalidMagic(u32),
    /// Unsupported link-layer header type in the PCAP global header.
    ///
    /// Only standard Ethernet (`DLT_EN10MB = 1`) is supported by `extract_udp_payload`.
    UnsupportedLinkType(u32),
    /// Invalid, non-IPv4, or truncated IEEE 802.3 Ethernet II frame.
    InvalidEthernetFrame(&'static str),
    /// Invalid, non-IPv4, non-UDP, or truncated IPv4 packet header.
    InvalidIpPacket(&'static str),
    /// Invalid or truncated RFC 768 UDP datagram header or payload.
    InvalidUdpDatagram(&'static str),
    /// Invalid or truncated Eurocontrol ASTERIX Data Block framing within UDP payload.
    InvalidAsterixFraming(&'static str),
}

/// Formats `PcapError` variants as human-readable protocol diagnostic messages.
impl fmt::Display for PcapError {
    /// Writes a descriptive error message including byte counts or hex magic numbers.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnexpectedEof { expected, actual } => {
                write!(
                    f,
                    "Unexpected EOF: expected at least {expected} bytes, found {actual}"
                )
            }
            Self::InvalidMagic(m) => write!(f, "Invalid PCAP magic number: 0x{m:08x}"),
            Self::UnsupportedLinkType(lt) => write!(f, "Unsupported link layer type: {lt}"),
            Self::InvalidEthernetFrame(msg) => write!(f, "Invalid Ethernet frame: {msg}"),
            Self::InvalidIpPacket(msg) => write!(f, "Invalid IPv4 packet: {msg}"),
            Self::InvalidUdpDatagram(msg) => write!(f, "Invalid UDP datagram: {msg}"),
            Self::InvalidAsterixFraming(msg) => write!(f, "Invalid ASTERIX framing: {msg}"),
        }
    }
}

/// Marks `PcapError` as a standard error type for `?` propagation in `std` callers.
impl std::error::Error for PcapError {}

/// Standard 24-byte `libpcap` global file header.
///
/// Appears once at offset `0..24` of a PCAP capture file and establishes
/// timestamp resolution, endianness for all multi-byte header integers,
/// snapshot cap (`snaplen`), and link-layer encapsulation (`network`).
///
/// # Normative References
/// - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) (Byte Order)
/// - [IETF PCAP Capture Format](https://www.ietf.org/archive/id/draft-gharris-opsawg-pcap-05.html)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PcapHeader {
    /// Normalized magic number indicating timestamp resolution (`0xa1b2c3d4` for
    /// microsecond captures, `0xa1b23c4d` for nanosecond captures).
    pub magic: u32,
    /// Major format version number (typically `2`).
    pub version_major: u16,
    /// Minor format version number (typically `4`).
    pub version_minor: u16,
    /// Signed GMT-to-local timezone offset in seconds (normally `0` in modern captures).
    pub thiszone: i32,
    /// Timestamp accuracy in significant figures (normally `0` in practice).
    pub sigfigs: u32,
    /// Snapshot length in bytes: maximum captured byte count per packet (`incl_len <= snaplen`).
    pub snaplen: u32,
    /// Link-layer header type identifier (`1` = `DLT_EN10MB` IEEE 802.3 Ethernet).
    pub network: u32,
    /// Byte order flag for multi-byte header fields (`true` = little-endian, `false` = big-endian).
    pub is_little_endian: bool,
}

/// Extracted raw packet record from a PCAP capture file.
///
/// Borrows the captured link-layer frame bytes zero-copy from the source buffer
/// via lifetime `'a`. Each record corresponds to a 16-byte PCAP packet header
/// followed immediately by `incl_len` captured frame bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PcapPacket<'a> {
    /// Packet arrival timestamp whole seconds since the UNIX epoch (`1970-01-01T00:00:00Z`).
    pub timestamp_sec: u32,
    /// Sub-second timestamp fraction in microseconds (magic `0xa1b2c3d4`) or
    /// nanoseconds (magic `0xa1b23c4d`), as indicated by `PcapHeader::magic`.
    pub timestamp_frac: u32,
    /// Captured link-layer packet frame slice of length `incl_len` bytes.
    pub data: &'a [u8],
}

/// Extracted Eurocontrol ASTERIX Data Block containing category, length, and raw bytes.
///
/// Represents a single self-delimiting ASTERIX Data Block extracted from a UDP
/// datagram payload. The layout mirrors a DFDL prefixed-length element:
///
/// ```text
/// +----------+-----------------+------------------------------+
/// | CAT (1B) | LEN (2B, BE)    | Data Records (LEN - 3 bytes) |
/// +----------+-----------------+------------------------------+
/// ```
///
/// # Normative References
/// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (Prefixed Length Framing)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsterixBlock<'a> {
    /// 1-byte ASTERIX Data Category identifier (e.g., `34`, `48`, `1`, `2`).
    pub category: u8,
    /// 2-byte big-endian declared block length in bytes, inclusive of the 3-byte
    /// `[CAT, LEN_HI, LEN_LO]` header (`length >= 3`).
    pub length: u16,
    /// Complete zero-copy ASTERIX Data Block slice (`raw_data.len() == length as usize`),
    /// beginning at the `CAT` byte so DFDL parsers receive the full framed block.
    pub raw_data: &'a [u8],
}

/// Bounds-checked helper to decode a 16-bit unsigned integer with explicit endianness.
///
/// # Arguments
/// * `slice` - Input byte buffer to read from.
/// * `offset` - 0-based byte offset of the 2-byte integer within `slice`.
/// * `is_le` - Byte order flag (`true` for little-endian, `false` for big-endian).
///
/// # Returns
/// The decoded `u16` value from `slice[offset..offset + 2]`.
///
/// # Errors
/// Returns `PcapError::UnexpectedEof` if `offset + 2` overflows `usize` or exceeds `slice.len()`.
///
/// # Normative References
/// - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) (Byte Order)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Unsigned Integer)
fn read_u16(slice: &[u8], offset: usize, is_le: bool) -> Result<u16, PcapError> {
    // Guard against usize wraparound when computing the exclusive end index.
    let end = match offset.checked_add(2) {
        Some(e) => e,
        None => {
            return Err(PcapError::UnexpectedEof {
                expected: usize::MAX,
                actual: slice.len(),
            })
        }
    };
    // Borrow exactly 2 bytes without panicking on short buffers.
    let b = slice.get(offset..end).ok_or(PcapError::UnexpectedEof {
        expected: end,
        actual: slice.len(),
    })?;
    let b0 = *b.first().unwrap_or(&0) as u16;
    let b1 = *b.get(1).unwrap_or(&0) as u16;
    // Assemble bytes in little-endian (LSB first) or big-endian (MSB first) order.
    if is_le {
        Ok(b0 | (b1 << 8))
    } else {
        Ok((b0 << 8) | b1)
    }
}

/// Bounds-checked helper to decode a 32-bit unsigned integer with explicit endianness.
///
/// # Arguments
/// * `slice` - Input byte buffer to read from.
/// * `offset` - 0-based byte offset of the 4-byte integer within `slice`.
/// * `is_le` - Byte order flag (`true` for little-endian, `false` for big-endian).
///
/// # Returns
/// The decoded `u32` value from `slice[offset..offset + 4]`.
///
/// # Errors
/// Returns `PcapError::UnexpectedEof` if `offset + 4` overflows `usize` or exceeds `slice.len()`.
///
/// # Normative References
/// - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) (Byte Order)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Unsigned Integer)
fn read_u32(slice: &[u8], offset: usize, is_le: bool) -> Result<u32, PcapError> {
    // Guard against usize wraparound when computing the exclusive end index.
    let end = match offset.checked_add(4) {
        Some(e) => e,
        None => {
            return Err(PcapError::UnexpectedEof {
                expected: usize::MAX,
                actual: slice.len(),
            })
        }
    };
    // Borrow exactly 4 bytes without panicking on short buffers.
    let b = slice.get(offset..end).ok_or(PcapError::UnexpectedEof {
        expected: end,
        actual: slice.len(),
    })?;
    let b0 = *b.first().unwrap_or(&0) as u32;
    let b1 = *b.get(1).unwrap_or(&0) as u32;
    let b2 = *b.get(2).unwrap_or(&0) as u32;
    let b3 = *b.get(3).unwrap_or(&0) as u32;
    // Assemble bytes in little-endian (LSB first) or big-endian (MSB first) order.
    if is_le {
        Ok(b0 | (b1 << 8) | (b2 << 16) | (b3 << 24))
    } else {
        Ok((b0 << 24) | (b1 << 16) | (b2 << 8) | b3)
    }
}

/// Parses the 24-byte `libpcap` global file header at the start of a capture buffer.
///
/// Reads the initial 4-byte magic number in big-endian order to determine both
/// timestamp precision (microsecond vs. nanosecond) and the byte order used by
/// all remaining global header fields and subsequent per-packet headers.
///
/// # Arguments
/// * `data` - Raw PCAP file byte slice starting at offset `0`.
///
/// # Returns
/// A tuple `(header, 24)` containing the decoded `PcapHeader` and the fixed
/// 24-byte header length (the starting offset of the first packet record).
///
/// # Errors
/// Returns [`PcapError`] (`UnexpectedEof` or `InvalidMagic`) if `data.len() < 24`
/// or the magic number does not match standard microsecond/nanosecond libpcap values.
///
/// # Normative References
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (Explicit Length Framing)
/// - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) (Byte Order)
pub fn parse_pcap_header(data: &[u8]) -> Result<(PcapHeader, usize), PcapError> {
    // Reject inputs shorter than the fixed 24-byte libpcap global header.
    if data.len() < 24 {
        return Err(PcapError::UnexpectedEof {
            expected: 24,
            actual: data.len(),
        });
    }

    // Inspect first 4 bytes in big-endian order to detect endianness and timestamp unit.
    let raw_magic = read_u32(data, 0, false)?;
    // Normalize byte-swapped magic numbers while recording `is_le` for remaining fields.
    let (magic, is_le) = match raw_magic {
        0xa1b2c3d4 => (raw_magic, false),
        0xd4c3b2a1 => (0xa1b2c3d4, true),
        0xa1b23c4d => (raw_magic, false), // nanosecond pcap
        0x4d3cb2a1 => (0xa1b23c4d, true),
        other => return Err(PcapError::InvalidMagic(other)),
    };

    // Decode version, timezone, timestamp accuracy, snapshot cap, and link type using `is_le`.
    let version_major = read_u16(data, 4, is_le)?;
    let version_minor = read_u16(data, 6, is_le)?;
    let thiszone = read_u32(data, 8, is_le)? as i32;
    let sigfigs = read_u32(data, 12, is_le)?;
    let snaplen = read_u32(data, 16, is_le)?;
    let network = read_u32(data, 20, is_le)?;

    Ok((
        PcapHeader {
            magic,
            version_major,
            version_minor,
            thiszone,
            sigfigs,
            snaplen,
            network,
            is_little_endian: is_le,
        },
        24,
    ))
}

/// Parses all sequential packet records from a PCAP byte buffer.
///
/// Begins scanning at byte offset `24` (immediately after the global header)
/// and reads 16-byte per-packet headers (`ts_sec`, `ts_frac`, `incl_len`,
/// `orig_len`) followed by `incl_len` bytes of captured frame data.
///
/// # Arguments
/// * `data` - Complete PCAP capture buffer including the 24-byte global header.
/// * `header` - Previously parsed `PcapHeader` providing `is_little_endian`.
///
/// # Returns
/// A `Vec` of zero-copy `PcapPacket` entries in capture order.
///
/// # Errors
/// Returns [`PcapError`] (`UnexpectedEof`) if a 16-byte packet header is present
/// whose declared `incl_len` bytes extend past the end of `data`. Trailing bytes
/// fewer than 16 at the end of the file terminate iteration cleanly.
///
/// # Normative References
/// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (Prefixed Length Framing)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Repeating Element Arrays)
pub fn parse_pcap_packets<'a>(
    data: &'a [u8],
    header: &PcapHeader,
) -> Result<Vec<PcapPacket<'a>>, PcapError> {
    let mut packets = Vec::new();
    // Skip the 24-byte global header to position at the first packet record.
    let mut offset = 24;

    while offset < data.len() {
        // Stop cleanly if fewer than 16 bytes remain for another per-packet header.
        let remaining = match data.len().checked_sub(offset) {
            Some(r) => r,
            None => break,
        };
        if remaining < 16 {
            break;
        }

        // Decode 16-byte packet record header: ts_sec (0..4), ts_frac (4..8),
        // incl_len (8..12), and orig_len (12..16).
        let ts_sec = read_u32(data, offset, header.is_little_endian)?;
        let ts_frac = read_u32(
            data,
            match offset.checked_add(4) {
                Some(o) => o,
                None => break,
            },
            header.is_little_endian,
        )?;
        let incl_len = read_u32(
            data,
            match offset.checked_add(8) {
                Some(o) => o,
                None => break,
            },
            header.is_little_endian,
        )? as usize;
        // Validate orig_len readability; captured slice length is governed by incl_len.
        let _orig_len = read_u32(
            data,
            match offset.checked_add(12) {
                Some(o) => o,
                None => break,
            },
            header.is_little_endian,
        )?;

        // Compute payload byte range [offset + 16 .. offset + 16 + incl_len) safely.
        let pkt_data_start = match offset.checked_add(16) {
            Some(s) => s,
            None => break,
        };
        let pkt_data_end = match pkt_data_start.checked_add(incl_len) {
            Some(e) => e,
            None => break,
        };

        // Truncated packet data for an advertised incl_len is a framing error.
        let pkt_slice = data
            .get(pkt_data_start..pkt_data_end)
            .ok_or(PcapError::UnexpectedEof {
                expected: pkt_data_end,
                actual: data.len(),
            })?;

        packets.push(PcapPacket {
            timestamp_sec: ts_sec,
            timestamp_frac: ts_frac,
            data: pkt_slice,
        });

        // Advance cursor directly to the next packet record header.
        offset = pkt_data_end;
    }

    Ok(packets)
}

/// Extracts the UDP payload slice from a raw IEEE 802.3 Ethernet II frame.
///
/// Unwraps three nested protocol headers using network byte order (big-endian):
/// 1. **Ethernet II** (14 bytes): requires `EtherType == 0x0800` (IPv4; VLAN tags
///    such as `0x8100` are not unwrapped).
/// 2. **IPv4** (20..60 bytes): validates `version == 4`, `IHL * 4 >= 20`, and
///    `protocol == 17` (UDP).
/// 3. **UDP** (8 bytes): validates `udp_len >= 8` and slices `8..udp_len` so
///    trailing Ethernet minimum-frame padding (beyond `udp_len`) is stripped.
///
/// # Arguments
/// * `frame` - Captured link-layer Ethernet frame bytes (typically `PcapPacket::data`).
///
/// # Returns
/// A zero-copy slice containing only the UDP application payload (`udp_len - 8` bytes).
///
/// # Errors
/// Returns [`PcapError`] (`InvalidEthernetFrame`, `InvalidIpPacket`, or
/// `InvalidUdpDatagram`) if any header is truncated, malformed, or encapsulates
/// an unsupported protocol.
///
/// # Normative References
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (Explicit Length Framing)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Big-Endian Binary Integers)
pub fn extract_udp_payload(frame: &[u8]) -> Result<&[u8], PcapError> {
    // Ethernet II header is 14 bytes: 6B dst MAC + 6B src MAC + 2B EtherType.
    if frame.len() < 14 {
        return Err(PcapError::InvalidEthernetFrame(
            "Frame shorter than 14 bytes",
        ));
    }

    // EtherType at bytes 12..14 must be 0x0800 (IPv4) in network byte order.
    let ethertype = read_u16(frame, 12, false)?;
    if ethertype != 0x0800 {
        return Err(PcapError::InvalidEthernetFrame(
            "Non-IPv4 EtherType (expected 0x0800)",
        ));
    }

    // Advance past the 14-byte Ethernet header and require minimum 20-byte IPv4 header.
    let ip_data = frame
        .get(14..)
        .ok_or(PcapError::InvalidEthernetFrame("Missing IP payload"))?;
    if ip_data.len() < 20 {
        return Err(PcapError::InvalidIpPacket(
            "IPv4 header shorter than 20 bytes",
        ));
    }

    // Byte 0 packs IP version (high nibble) and IHL in 32-bit words (low nibble).
    let first_byte = *ip_data.first().unwrap_or(&0);
    let ip_version = first_byte >> 4;
    let ihl = (first_byte & 0x0f) as usize;
    let ip_header_len = match ihl.checked_mul(4) {
        Some(l) => l,
        None => return Err(PcapError::InvalidIpPacket("Invalid IHL overflow")),
    };

    // Enforce IPv4 and verify IHL covers at least the 20-byte base header and fits in ip_data.
    if ip_version != 4 {
        return Err(PcapError::InvalidIpPacket("Expected IPv4 packet"));
    }
    if ip_header_len < 20 || ip_data.len() < ip_header_len {
        return Err(PcapError::InvalidIpPacket("Truncated IPv4 options"));
    }

    // Check IPv4 protocol field at byte 9 (17 = UDP).
    let protocol = *ip_data.get(9).unwrap_or(&0);
    if protocol != 17 {
        return Err(PcapError::InvalidIpPacket("Expected UDP protocol (17)"));
    }

    // Advance past IPv4 header (including any IPv4 options) to the 8-byte UDP header.
    let udp_data = ip_data
        .get(ip_header_len..)
        .ok_or(PcapError::InvalidIpPacket("Missing UDP payload"))?;
    if udp_data.len() < 8 {
        return Err(PcapError::InvalidUdpDatagram(
            "UDP header shorter than 8 bytes",
        ));
    }

    // Read UDP total length (header + payload, in bytes) at bytes 4..6 of UDP header.
    let udp_len = read_u16(udp_data, 4, false)? as usize;
    if udp_len < 8 {
        return Err(PcapError::InvalidUdpDatagram(
            "UDP length less than 8 bytes",
        ));
    }

    // Compute exact UDP payload span [8 .. udp_len) to strip trailing Ethernet padding.
    let payload_len = match udp_len.checked_sub(8) {
        Some(l) => l,
        None => {
            return Err(PcapError::InvalidUdpDatagram(
                "UDP length arithmetic underflow",
            ))
        }
    };

    let payload_end = match 8usize.checked_add(payload_len) {
        Some(e) => e,
        None => return Err(PcapError::InvalidUdpDatagram("UDP payload range overflow")),
    };

    udp_data
        .get(8..payload_end)
        .ok_or(PcapError::InvalidUdpDatagram("Truncated UDP payload"))
}

/// Extracts all sequential ASTERIX Data Blocks from a UDP datagram payload.
///
/// Each ASTERIX Data Block begins with a 3-byte big-endian framing header:
/// - `CAT` (1 byte, 0-based offset `0`): ASTERIX Category identifier (e.g., `34`, `48`, `1`, `2`).
/// - `LEN` (2 bytes, big-endian, offset `1..3`): total block length in bytes,
///   inclusive of the 3-byte `[CAT, LEN_HI, LEN_LO]` header (`LEN >= 3`).
///
/// # Arguments
/// * `payload` - Unwrapped UDP payload slice (typically returned by `extract_udp_payload`).
///
/// # Returns
/// A `Vec` of zero-copy `AsterixBlock` slices covering `payload` end-to-end.
/// Returns an empty `Vec` if `payload` is empty.
///
/// # Errors
/// Returns [`PcapError`] (`InvalidAsterixFraming` or `UnexpectedEof`) if 1 or 2
/// trailing bytes remain (`remaining < 3`), if `length < 3`, or if `offset + length`
/// overflows `usize` or extends past `payload.len()`.
///
/// # Normative References
/// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (Prefixed Length Framing)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Repeating Element Arrays)
pub fn extract_asterix_blocks<'a>(payload: &'a [u8]) -> Result<Vec<AsterixBlock<'a>>, PcapError> {
    let mut blocks = Vec::new();
    let mut offset = 0;

    while offset < payload.len() {
        // Every non-empty remainder in a UDP ASTERIX payload must fit a 3-byte header.
        let remaining = match payload.len().checked_sub(offset) {
            Some(r) => r,
            None => break,
        };
        if remaining < 3 {
            return Err(PcapError::InvalidAsterixFraming(
                "Incomplete ASTERIX header at end of payload",
            ));
        }

        // Read 1-byte Category and 2-byte big-endian inclusive block length.
        let category = *payload.get(offset).unwrap_or(&0);
        let length_offset = match offset.checked_add(1) {
            Some(o) => o,
            None => break,
        };
        let length = read_u16(payload, length_offset, false)?;

        // Declared ASTERIX length includes the 3-byte header itself, so < 3 is invalid.
        if length < 3 {
            return Err(PcapError::InvalidAsterixFraming(
                "ASTERIX block length cannot be less than 3 bytes",
            ));
        }

        // Compute block slice end [offset .. offset + length) with overflow protection.
        let block_len = length as usize;
        let block_end = match offset.checked_add(block_len) {
            Some(e) => e,
            None => {
                return Err(PcapError::InvalidAsterixFraming(
                    "ASTERIX block length overflow",
                ))
            }
        };

        // Ensure the declared block fits completely within the UDP payload boundary.
        let raw_block = payload
            .get(offset..block_end)
            .ok_or(PcapError::InvalidAsterixFraming(
                "ASTERIX block extends beyond UDP payload boundary",
            ))?;

        blocks.push(AsterixBlock {
            category,
            length,
            raw_data: raw_block,
        });

        // Advance cursor to the next concatenated ASTERIX Data Block.
        offset = block_end;
    }

    Ok(blocks)
}
