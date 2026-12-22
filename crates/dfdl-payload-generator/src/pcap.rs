//! High-performance, zero-dependency PCAP (Packet Capture) format generator and parser.
//!
//! Conforms to the Libpcap / tcpdump capture file specification and IEEE 802.3 / IETF RFC 791 /
//! RFC 768 standards for Ethernet, IPv4, and UDP encapsulation of synthetic DFDL payloads.
//!
//! # Architecture & Format Invariants
//! - **Global header (24 octets):** Explicit little-endian fields (`magic`, `version_major = 2`,
//!   `version_minor = 4`, `thiszone = 0`, `sigfigs = 0`, `snaplen`, `link_type`) written by
//!   [`PcapWriter::write_header`] and parsed (accepting LE or swapped BE magic) by [`PcapFile::parse`].
//! - **Packet record header (16 octets):** Explicit little-endian `ts_sec`, `ts_usec`, `incl_len`,
//!   and `orig_len`, immediately followed by `incl_len = min(data.len(), snaplen)` frame bytes.
//! - **Encapsulated wire frames:** Network-order (big-endian) 14-byte Ethernet II header,
//!   20-byte IPv4 header (IHL = 5, protocol = 17), and 8-byte UDP header, limiting UDP payloads
//!   to `65_507` octets (`65_535 - 20 - 8`).
//!
//! # Normative References
//! - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (prefixed-length packet records)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (binary integer byte ordering)
//! - [IETF PCAP Capture Format](https://www.ietf.org/archive/id/draft-gharris-opsawg-pcap-05.html)

use std::io::{self, Write};

/// Standard PCAP global header magic numbers defining byte ordering and timestamp resolution.
///
/// Libpcap readers inspect the first 4 octets to detect whether header integer fields match
/// host byte order (`0xa1b2_c3d4`) or are byte-swapped, and whether `ts_usec` carries
/// microseconds or nanoseconds.
pub mod magic {
    /// Standard microsecond-resolution PCAP magic number (native / host byte order).
    pub const TCPDUMP_MICROSECOND: u32 = 0xa1b2_c3d4;
    /// Nanosecond-resolution PCAP magic number (`ts_usec` interpreted as nanoseconds).
    pub const TCPDUMP_NANOSECOND: u32 = 0xa1b2_3c4d;
}

/// Link-layer header types (`LINKTYPE_*`) as specified by tcpdump / libpcap.
///
/// Stored as the 32-bit `network` field at bytes `[20..24]` of the PCAP global header to tell
/// capture decoders which protocol header begins each packet record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LinkType {
    /// IEEE 802.3 Ethernet link layer (`LINKTYPE_ETHERNET = 1`), starting with 14-octet MAC header.
    #[default]
    Ethernet = 1,
    /// Raw IPv4 / IPv6 datagram without a link-layer header (`LINKTYPE_RAW = 101`).
    RawIp = 101,
    /// User-defined private link layer 0 (`LINKTYPE_USER0 = 147`) for custom DFDL dissector rules.
    User0 = 147,
    /// Raw unencapsulated protocol payload (`LINKTYPE_IPV4 = 228`).
    Raw = 228,
}

/// Link-layer and IPv4 addressing configuration for synthetic Ethernet/IPv4/UDP frames.
///
/// All address octets are stored in network byte order (most-significant octet at index `0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetworkConfig {
    /// Source IEEE 802.3 MAC address (6 octets, big-endian / transmission order).
    pub src_mac: [u8; 6],
    /// Destination IEEE 802.3 MAC address (6 octets, big-endian / transmission order).
    pub dst_mac: [u8; 6],
    /// Source IPv4 address (4 octets, network byte order).
    pub src_ip: [u8; 4],
    /// Destination IPv4 address (4 octets, network byte order).
    pub dst_ip: [u8; 4],
}

impl Default for NetworkConfig {
    /// Returns a deterministic private-network addressing configuration (`192.168.1.100 ->
    /// 192.168.1.200`) with locally-unique synthetic MAC addresses.
    fn default() -> Self {
        Self {
            src_mac: [0x00, 0x1A, 0x2B, 0x3C, 0x4D, 0x5E],
            dst_mac: [0x00, 0x50, 0x56, 0xC0, 0x00, 0x01],
            src_ip: [192, 168, 1, 100],
            dst_ip: [192, 168, 1, 200],
        }
    }
}

/// Layer 4 / framing transport mode applied when writing encapsulated packets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportProtocol {
    /// Writes `payload` verbatim without adding Ethernet, IPv4, or UDP headers.
    Raw,
    /// Wraps `payload` in an Ethernet II (14B) + IPv4 (20B) + UDP (8B) frame.
    Udp {
        /// Source UDP port in host byte order (serialized big-endian on the wire).
        src_port: u16,
        /// Destination UDP port in host byte order (e.g., `5602` for STANAG 5602 SIMPLE).
        dst_port: u16,
    },
}

impl Default for TransportProtocol {
    /// Defaults to UDP port `5602` (STANAG 5602 SIMPLE) for both source and destination ports.
    fn default() -> Self {
        Self::Udp {
            src_port: 5602,
            dst_port: 5602,
        }
    }
}

/// Represents a single captured packet record within a PCAP stream.
///
/// Maps directly to the 16-octet PCAP packet header (`ts_sec`, `ts_usec`, `incl_len`, `orig_len`)
/// paired with the captured frame octets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PcapPacket {
    /// Whole seconds since the Unix epoch (1970-01-01T00:00:00Z).
    pub ts_sec: u32,
    /// Sub-second offset in microseconds (`[0, 999_999]`), or nanoseconds when nanosecond magic is used.
    pub ts_usec: u32,
    /// Captured packet frame bytes (at most `snaplen` octets when serialized).
    pub data: Vec<u8>,
}

/// Builder and streaming serializer for standard libpcap capture files.
///
/// Produces a 24-octet global header followed by zero or more 16-octet packet records,
/// optionally encapsulating raw DFDL payloads inside Ethernet / IPv4 / UDP frames.
#[derive(Debug, Clone)]
pub struct PcapWriter {
    /// Configured link-layer header type written to global header bytes `[20..24]`.
    pub link_type: LinkType,
    /// Maximum number of octets stored per packet (`incl_len = min(data.len(), snaplen)`).
    pub snaplen: u32,
}

impl Default for PcapWriter {
    /// Returns a [`PcapWriter`] configured for [`LinkType::Ethernet`] and a 65,535-octet `snaplen`.
    fn default() -> Self {
        Self {
            link_type: LinkType::Ethernet,
            snaplen: 65535,
        }
    }
}

impl PcapWriter {
    /// Creates a new [`PcapWriter`] with the specified link-layer type and default `snaplen` (`65535`).
    ///
    /// # Arguments
    /// * `link_type` - Link-layer header format advertised in the PCAP global header.
    ///
    /// # Returns
    /// A configured [`PcapWriter`] instance.
    pub fn new(link_type: LinkType) -> Self {
        Self {
            link_type,
            snaplen: 65535,
        }
    }

    /// Writes the 24-octet global PCAP header to `w` in native host byte order.
    ///
    /// # Arguments
    /// * `w` - Output sink implementing [`Write`].
    ///
    /// # Errors
    /// Propagates any [`io::Error`] returned by `w.write_all`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (binary integer endianness)
    /// - [IETF PCAP Capture Format](https://www.ietf.org/archive/id/draft-gharris-opsawg-pcap-05.html)
    pub fn write_header<W: Write>(&self, w: &mut W) -> io::Result<()> {
        // Allocate fixed 24-byte global header buffer (magic, version, tz, sigfigs, snaplen, link).
        // Layout (octets):
        //   [0..4]   magic_number  (0xa1b2c3d4, native endian)
        //   [4..6]   version_major (2)
        //   [6..8]   version_minor (4)
        //   [8..12]  thiszone      (0 = UTC)
        //   [12..16] sigfigs       (0 = nominal accuracy)
        //   [16..20] snaplen       (max captured octets per packet)
        //   [20..24] network       (LinkType code)
        let mut hdr = [0u8; 24];
        // Serialize global header in deterministic little-endian byte order (`AUD-017`).
        let magic = magic::TCPDUMP_MICROSECOND.to_le_bytes();
        let v_major = 2u16.to_le_bytes();
        let v_minor = 4u16.to_le_bytes();
        let thiszone = 0i32.to_le_bytes();
        let sigfigs = 0u32.to_le_bytes();
        let snaplen = self.snaplen.to_le_bytes();
        let network = (self.link_type as u32).to_le_bytes();

        // Populate each header field via bounds-checked slices to avoid panicking indexing.
        if let Some(dest) = hdr.get_mut(0..4) {
            dest.copy_from_slice(&magic);
        }
        if let Some(dest) = hdr.get_mut(4..6) {
            dest.copy_from_slice(&v_major);
        }
        if let Some(dest) = hdr.get_mut(6..8) {
            dest.copy_from_slice(&v_minor);
        }
        if let Some(dest) = hdr.get_mut(8..12) {
            dest.copy_from_slice(&thiszone);
        }
        if let Some(dest) = hdr.get_mut(12..16) {
            dest.copy_from_slice(&sigfigs);
        }
        if let Some(dest) = hdr.get_mut(16..20) {
            dest.copy_from_slice(&snaplen);
        }
        if let Some(dest) = hdr.get_mut(20..24) {
            dest.copy_from_slice(&network);
        }

        w.write_all(&hdr)
    }

    /// Writes a single packet record (16-octet header + captured payload) to `w`.
    ///
    /// If `data.len()` exceeds `self.snaplen`, `incl_len` is clamped to `self.snaplen` while
    /// `orig_len` preserves the full pre-truncation byte length.
    ///
    /// # Arguments
    /// * `w` - Output sink implementing [`Write`].
    /// * `ts_sec` - Packet capture timestamp in whole seconds since the Unix epoch.
    /// * `ts_usec` - Microsecond sub-second offset (`[0, 999_999]`).
    /// * `data` - Raw link-layer frame (or raw payload) octets.
    ///
    /// # Errors
    /// Propagates any [`io::Error`] from writing either the 16-octet header or the frame slice.
    pub fn write_packet<W: Write>(
        &self,
        w: &mut W,
        ts_sec: u32,
        ts_usec: u32,
        data: &[u8],
    ) -> io::Result<()> {
        let mut pkt_hdr = [0u8; 16];
        // Clamp captured length to `snaplen` while recording original wire length in `orig_len`.
        let incl_len = (data.len() as u32).min(self.snaplen);
        let orig_len = data.len() as u32;

        // Encode 16-octet packet record header in explicit little-endian matching the global header.
        if let Some(dest) = pkt_hdr.get_mut(0..4) {
            dest.copy_from_slice(&ts_sec.to_le_bytes());
        }
        if let Some(dest) = pkt_hdr.get_mut(4..8) {
            dest.copy_from_slice(&ts_usec.to_le_bytes());
        }
        if let Some(dest) = pkt_hdr.get_mut(8..12) {
            dest.copy_from_slice(&incl_len.to_le_bytes());
        }
        if let Some(dest) = pkt_hdr.get_mut(12..16) {
            dest.copy_from_slice(&orig_len.to_le_bytes());
        }

        // Write header first, then emit exactly `incl_len` payload bytes.
        w.write_all(&pkt_hdr)?;
        if let Some(slice) = data.get(..incl_len as usize) {
            w.write_all(slice)?;
        }
        Ok(())
    }

    /// Encapsulates a DFDL payload according to `transport` and writes it as a PCAP record.
    ///
    /// # Arguments
    /// * `w` - Output sink implementing [`Write`].
    /// * `ts_sec` - Packet timestamp whole seconds.
    /// * `ts_usec` - Packet timestamp microseconds.
    /// * `config` - Ethernet MAC and IPv4 addressing used for [`TransportProtocol::Udp`].
    /// * `transport` - Encapsulation mode (`Raw` passthrough or `Udp` over Ethernet/IPv4).
    /// * `payload` - Application-layer payload octets (e.g., DFDL-encoded binary message).
    ///
    /// # Errors
    /// Returns [`io::ErrorKind::InvalidInput`] if `transport` is [`TransportProtocol::Udp`] and
    /// `payload.len() > 65_507`, or propagates I/O write failures from `w`.
    pub fn write_encapsulated_packet<W: Write>(
        &self,
        w: &mut W,
        ts_sec: u32,
        ts_usec: u32,
        config: &NetworkConfig,
        transport: &TransportProtocol,
        payload: &[u8],
    ) -> io::Result<()> {
        // Select raw passthrough or full Ethernet/IPv4/UDP wire framing.
        let frame = match transport {
            TransportProtocol::Raw => payload.to_vec(),
            TransportProtocol::Udp { src_port, dst_port } => {
                Self::try_build_ethernet_ip_udp_frame(config, *src_port, *dst_port, payload)?
            }
        };
        self.write_packet(w, ts_sec, ts_usec, &frame)
    }

    /// Serializes an in-memory slice of [`PcapPacket`] records into a complete PCAP byte buffer.
    ///
    /// # Arguments
    /// * `packets` - Ordered packet records to emit after the 24-octet global header.
    ///
    /// # Returns
    /// A `Vec<u8>` containing a valid self-contained PCAP capture file.
    ///
    /// # Errors
    /// Propagates any [`io::Error`] emitted while serializing headers or packet records.
    pub fn to_bytes(&self, packets: &[PcapPacket]) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        // Emit global header once before appending each packet record sequentially.
        self.write_header(&mut out)?;
        for p in packets {
            self.write_packet(&mut out, p.ts_sec, p.ts_usec, &p.data)?;
        }
        Ok(out)
    }

    /// Builds a complete Ethernet (14B) + IPv4 (20B) + UDP (8B) frame around `payload`, rejecting
    /// payloads that exceed the maximum IPv4 UDP datagram capacity (`65_507` bytes).
    ///
    /// Both the IPv4 header checksum (RFC 791) and UDP pseudo-header checksum (RFC 768) are
    /// computed and embedded in big-endian network order.
    ///
    /// # Arguments
    /// * `config` - Source/destination MAC and IPv4 addresses.
    /// * `src_port` - Source UDP port number (host order).
    /// * `dst_port` - Destination UDP port number (host order).
    /// * `payload` - UDP payload octets (`0..=65_507` bytes).
    ///
    /// # Returns
    /// The complete wire-format Ethernet frame as a `Vec<u8>` of length `42 + payload.len()`.
    ///
    /// # Errors
    /// Returns [`io::ErrorKind::InvalidInput`] if `payload.len() > 65_507` (`65_535 - 20 - 8`),
    /// which cannot fit in the 16-bit IPv4 `Total Length` field.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (big-endian network integers)
    pub fn try_build_ethernet_ip_udp_frame(
        config: &NetworkConfig,
        src_port: u16,
        dst_port: u16,
        payload: &[u8],
    ) -> io::Result<Vec<u8>> {
        // IPv4 Total Length is 16-bit (`65_535` max) minus 20B IPv4 header minus 8B UDP header = 65_507.
        const MAX_UDP_PAYLOAD: usize = 65_507;
        if payload.len() > MAX_UDP_PAYLOAD {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "UDP payload length {} exceeds IPv4 UDP maximum ({MAX_UDP_PAYLOAD} bytes)",
                    payload.len()
                ),
            ));
        }
        // Compute UDP length (>= 8), IPv4 total length (>= 28), and exact Ethernet frame capacity.
        let udp_len = (8usize.saturating_add(payload.len()) as u16).max(8);
        let ip_total_len = (20usize.saturating_add(udp_len as usize) as u16).max(28);
        let total_frame_size = 14usize.saturating_add(ip_total_len as usize);

        let mut frame = Vec::with_capacity(total_frame_size);

        // 1. Ethernet Header (14 bytes)
        frame.extend_from_slice(&config.dst_mac);
        frame.extend_from_slice(&config.src_mac);
        frame.extend_from_slice(&0x0800u16.to_be_bytes()); // IPv4 EtherType

        // 2. IPv4 Header (20 bytes)
        let ip_start = frame.len();
        frame.push(0x45); // Version 4, IHL 5
        frame.push(0x00); // DSCP 0, ECN 0
        frame.extend_from_slice(&ip_total_len.to_be_bytes());
        frame.extend_from_slice(&0x0001u16.to_be_bytes()); // Identification
        frame.extend_from_slice(&0x4000u16.to_be_bytes()); // Flags (Don't Fragment)
        frame.push(64); // TTL = 64
        frame.push(17); // Protocol = 17 (UDP)
        frame.extend_from_slice(&0x0000u16.to_be_bytes()); // Placeholder checksum
        frame.extend_from_slice(&config.src_ip);
        frame.extend_from_slice(&config.dst_ip);

        // Calculate and insert IPv4 header checksum
        let ip_cksum = if let Some(ip_bytes) = frame.get(ip_start..ip_start.saturating_add(20)) {
            Self::compute_internet_checksum(ip_bytes)
        } else {
            0
        };
        // Patch the 16-bit IPv4 header checksum at bytes `[10..12]` within the IPv4 header.
        if let Some(dest) = frame.get_mut(ip_start.saturating_add(10)..ip_start.saturating_add(12))
        {
            dest.copy_from_slice(&ip_cksum.to_be_bytes());
        }

        // 3. UDP Header (8 bytes)
        let udp_start = frame.len();
        frame.extend_from_slice(&src_port.to_be_bytes());
        frame.extend_from_slice(&dst_port.to_be_bytes());
        frame.extend_from_slice(&udp_len.to_be_bytes());
        frame.extend_from_slice(&0x0000u16.to_be_bytes()); // Checksum placeholder

        // 4. Payload
        frame.extend_from_slice(payload);

        // Calculate and insert UDP checksum over IPv4 pseudo-header
        let udp_cksum = Self::compute_udp_checksum(
            &config.src_ip,
            &config.dst_ip,
            if let Some(udp_data) = frame.get(udp_start..) {
                udp_data
            } else {
                &[]
            },
        );
        // Per RFC 768, a computed UDP checksum of `0x0000` is transmitted as `0xFFFF`
        // because `0x0000` signals "no checksum generated" over IPv4.
        let final_cksum = if udp_cksum == 0 { 0xFFFF } else { udp_cksum };
        if let Some(dest) = frame.get_mut(udp_start.saturating_add(6)..udp_start.saturating_add(8))
        {
            dest.copy_from_slice(&final_cksum.to_be_bytes());
        }

        Ok(frame)
    }

    /// Builds an Ethernet / IPv4 / UDP frame, clamping any payload past `65_507` bytes.
    ///
    /// Prefer [`Self::try_build_ethernet_ip_udp_frame`] to reject oversized payloads explicitly.
    ///
    /// # Arguments
    /// * `config` - Source/destination MAC and IPv4 addresses.
    /// * `src_port` - Source UDP port number (host order).
    /// * `dst_port` - Destination UDP port number (host order).
    /// * `payload` - Payload octets; truncated silently to `65_507` bytes if longer.
    ///
    /// # Returns
    /// The encoded Ethernet/IPv4/UDP frame bytes.
    #[must_use]
    pub fn build_ethernet_ip_udp_frame(
        config: &NetworkConfig,
        src_port: u16,
        dst_port: u16,
        payload: &[u8],
    ) -> Vec<u8> {
        // Clamp payload to the IPv4 UDP maximum so `try_build_ethernet_ip_udp_frame` cannot fail.
        let bounded = payload.get(..payload.len().min(65_507)).unwrap_or(payload);
        Self::try_build_ethernet_ip_udp_frame(config, src_port, dst_port, bounded)
            .unwrap_or_default()
    }

    /// Computes the RFC 791 / RFC 1071 16-bit one's-complement Internet checksum over `bytes`.
    ///
    /// Treats consecutive pairs as big-endian 16-bit words; if `bytes.len()` is odd, the final
    /// octet is padded on the right with a zero byte (`b1 << 8`). Callers must zero any
    /// embedded checksum field in `bytes` prior to calling this function.
    ///
    /// # Arguments
    /// * `bytes` - Big-endian header or message slice to checksum.
    ///
    /// # Returns
    /// The one's-complement 16-bit checksum in host byte order (serialize with `.to_be_bytes()`).
    pub fn compute_internet_checksum(bytes: &[u8]) -> u16 {
        let mut sum = 0u32;
        let mut i = 0;
        // Accumulate 16-bit big-endian words, zero-padding a trailing odd byte on the right.
        while i < bytes.len() {
            let b1 = *bytes.get(i).unwrap_or(&0) as u32;
            let b2 = *bytes.get(i.saturating_add(1)).unwrap_or(&0) as u32;
            let word = if i.saturating_add(1) < bytes.len() {
                (b1 << 8) | b2
            } else {
                b1 << 8
            };
            sum = sum.saturating_add(word);
            i = i.saturating_add(2);
        }
        // End-around carry folding into 16 bits before one's-complement inversion.
        while (sum >> 16) > 0 {
            sum = (sum & 0xFFFF).saturating_add(sum >> 16);
        }
        !(sum as u16)
    }

    /// Computes the RFC 768 UDP checksum over the 12-octet IPv4 pseudo-header and `udp_segment`.
    ///
    /// Automatically skips bytes `[6..8]` of `udp_segment` (the UDP checksum field itself) so
    /// callers do not need to zero it beforehand. Note that RFC 768 maps a `0x0000` result to
    /// `0xFFFF` on the wire (handled by [`Self::try_build_ethernet_ip_udp_frame`]).
    ///
    /// # Arguments
    /// * `src_ip` - Source IPv4 address (4 octets, network order).
    /// * `dst_ip` - Destination IPv4 address (4 octets, network order).
    /// * `udp_segment` - Complete UDP header (8 octets) followed by payload octets.
    ///
    /// # Returns
    /// The raw 16-bit one's-complement checksum in host byte order.
    pub fn compute_udp_checksum(src_ip: &[u8; 4], dst_ip: &[u8; 4], udp_segment: &[u8]) -> u16 {
        let mut sum = 0u32;

        // Build the 12-octet IPv4 pseudo-header (RFC 768):
        //   [0..4]   Source IPv4 address
        //   [4..8]   Destination IPv4 address
        //   [8]      Zero padding (0x00)
        //   [9]      Protocol (17 = UDP)
        //   [10..12] UDP length (header + payload, in octets)
        // Pseudo-header: Source IP (2 words)
        let s1 =
            ((*src_ip.first().unwrap_or(&0) as u32) << 8) | (*src_ip.get(1).unwrap_or(&0) as u32);
        let s2 =
            ((*src_ip.get(2).unwrap_or(&0) as u32) << 8) | (*src_ip.get(3).unwrap_or(&0) as u32);
        sum = sum.saturating_add(s1).saturating_add(s2);

        // Pseudo-header: Destination IP (2 words)
        let d1 =
            ((*dst_ip.first().unwrap_or(&0) as u32) << 8) | (*dst_ip.get(1).unwrap_or(&0) as u32);
        let d2 =
            ((*dst_ip.get(2).unwrap_or(&0) as u32) << 8) | (*dst_ip.get(3).unwrap_or(&0) as u32);
        sum = sum.saturating_add(d1).saturating_add(d2);

        // Pseudo-header: Zero (1 byte) + Protocol UDP 17 (1 byte)
        sum = sum.saturating_add(17);

        // Pseudo-header: UDP Length
        let udp_len = udp_segment.len() as u32;
        sum = sum.saturating_add(udp_len);

        // UDP Header + Data
        let mut i = 0;
        while i < udp_segment.len() {
            // Skip the checksum field itself (bytes 6 and 7 of UDP header)
            if i == 6 {
                i = i.saturating_add(2);
                continue;
            }
            // Pair adjacent octets as a big-endian 16-bit word, zero-padding an odd tail byte.
            let b1 = *udp_segment.get(i).unwrap_or(&0) as u32;
            let b2 = *udp_segment.get(i.saturating_add(1)).unwrap_or(&0) as u32;
            let word = if i.saturating_add(1) < udp_segment.len() {
                (b1 << 8) | b2
            } else {
                b1 << 8
            };
            sum = sum.saturating_add(word);
            i = i.saturating_add(2);
        }

        // Fold end-around carries into 16 bits and return the bitwise one's complement.
        while (sum >> 16) > 0 {
            sum = (sum & 0xFFFF).saturating_add(sum >> 16);
        }
        !(sum as u16)
    }
}

impl PcapPacket {
    /// Extracts the application payload slice from an Ethernet + IPv4 + UDP packet frame.
    ///
    /// Accounts for variable-length IPv4 options by decoding the 4-bit IHL nibble (`data[14] &
    /// 0x0F`, in 32-bit words) after checking the minimum 42-octet Ethernet/IPv4/UDP size.
    ///
    /// # Returns
    /// `Some(&[u8])` pointing past the 14-octet Ethernet, `IHL * 4`-octet IPv4, and 8-octet UDP
    /// headers, or `None` if `self.data` is shorter than `42` bytes or `14 + ihl + 8`.
    pub fn extract_udp_payload(&self) -> Option<&[u8]> {
        // Minimum Ethernet (14) + IPv4 (20) + UDP (8) headers require at least 42 octets.
        if self.data.len() < 42 {
            return None;
        }
        // Compute IPv4 header byte length from the low nibble (IHL in 32-bit words).
        let ihl = usize::from(*self.data.get(14)? & 0x0F).saturating_mul(4);
        let udp_start = 14usize.saturating_add(ihl);
        let payload_start = udp_start.saturating_add(8);
        // Guard against IPv4 options pushing `payload_start` past the captured packet length.
        if self.data.len() < payload_start {
            return None;
        }
        self.data.get(payload_start..)
    }
}

/// In-memory representation of a parsed PCAP capture file.
///
/// Stores global header metadata alongside all complete packet records parsed from the capture
/// stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PcapFile {
    /// PCAP magic number (e.g., `0xa1b2_c3d4` for microsecond native order).
    pub magic: u32,
    /// Capture format major version number (typically `2`).
    pub version_major: u16,
    /// Capture format minor version number (typically `4`).
    pub version_minor: u16,
    /// Maximum snapshot length (`snaplen`) advertised by the global header.
    pub snaplen: u32,
    /// Link-layer header type code (`LINKTYPE_*`, e.g., `1` for Ethernet).
    pub link_type: u32,
    /// Ordered vector of parsed packet records.
    pub packets: Vec<PcapPacket>,
}

impl PcapFile {
    /// Parses a raw PCAP byte slice into a structured [`PcapFile`].
    ///
    /// Decodes the 24-octet global header using little-endian (or swapped big-endian magic), then
    /// iterates through 16-octet packet record headers and `incl_len`-sized payloads. Any
    /// truncated trailing record header or incomplete trailing payload terminates parsing cleanly.
    ///
    /// # Arguments
    /// * `bytes` - Complete or prefix-valid PCAP capture byte buffer.
    ///
    /// # Returns
    /// A [`PcapFile`] containing the parsed global header fields and packet records.
    ///
    /// # Errors
    /// Returns [`io::ErrorKind::UnexpectedEof`] if `bytes.len() < 24` (too short for the global
    /// PCAP header).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (prefixed packet record lengths)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (binary integer decoding)
    pub fn parse(bytes: &[u8]) -> io::Result<Self> {
        // Reject buffers too short to contain the mandatory 24-byte global PCAP header.
        if bytes.len() < 24 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "PCAP buffer too small for 24-byte global header",
            ));
        }

        // Decode global header fields in explicit little-endian byte order, auto-detecting
        // byte-swapped big-endian PCAP files via `0xd4c3_b2a1` / `0x4d3c_b2a1` (`AUD-017`).
        let raw_magic = bytes
            .get(0..4)
            .and_then(|s| s.try_into().ok())
            .unwrap_or_default();
        let magic_le = u32::from_le_bytes(raw_magic);
        let is_be = matches!(magic_le, 0xd4c3_b2a1 | 0x4d3c_b2a1);
        let read_u16 = |b: [u8; 2]| {
            if is_be {
                u16::from_be_bytes(b)
            } else {
                u16::from_le_bytes(b)
            }
        };
        let read_u32 = |b: [u8; 4]| {
            if is_be {
                u32::from_be_bytes(b)
            } else {
                u32::from_le_bytes(b)
            }
        };
        let magic = read_u32(raw_magic);
        let version_major = read_u16(
            bytes
                .get(4..6)
                .and_then(|s| s.try_into().ok())
                .unwrap_or_default(),
        );
        let version_minor = read_u16(
            bytes
                .get(6..8)
                .and_then(|s| s.try_into().ok())
                .unwrap_or_default(),
        );
        let snaplen = read_u32(
            bytes
                .get(16..20)
                .and_then(|s| s.try_into().ok())
                .unwrap_or_default(),
        );
        let link_type = read_u32(
            bytes
                .get(20..24)
                .and_then(|s| s.try_into().ok())
                .unwrap_or_default(),
        );

        let mut packets = Vec::new();
        let mut offset = 24usize;

        // Parse sequential 16-byte packet headers followed by `incl_len` payload bytes.
        // Packet record header layout (matching global header endianness):
        //   [0..4]   ts_sec   (Unix seconds)
        //   [4..8]   ts_usec  (microsecond offset)
        //   [8..12]  incl_len (captured octets present in file)
        //   [12..16] orig_len (original wire octets before snaplen truncation)
        while offset.saturating_add(16) <= bytes.len() {
            let ts_sec = read_u32(
                bytes
                    .get(offset..offset.saturating_add(4))
                    .and_then(|s| s.try_into().ok())
                    .unwrap_or_default(),
            );
            let ts_usec = read_u32(
                bytes
                    .get(offset.saturating_add(4)..offset.saturating_add(8))
                    .and_then(|s| s.try_into().ok())
                    .unwrap_or_default(),
            );
            let incl_len = read_u32(
                bytes
                    .get(offset.saturating_add(8)..offset.saturating_add(12))
                    .and_then(|s| s.try_into().ok())
                    .unwrap_or_default(),
            ) as usize;

            // Advance past the 16-byte packet header (`orig_len` at `offset + 12..16` is skipped).
            offset = offset.saturating_add(16);

            // Stop cleanly on a truncated trailing packet payload rather than panicking.
            if offset.saturating_add(incl_len) > bytes.len() {
                break;
            }

            let data = bytes
                .get(offset..offset.saturating_add(incl_len))
                .unwrap_or(&[])
                .to_vec();
            offset = offset.saturating_add(incl_len);

            packets.push(PcapPacket {
                ts_sec,
                ts_usec,
                data,
            });
        }

        Ok(Self {
            magic,
            version_major,
            version_minor,
            snaplen,
            link_type,
            packets,
        })
    }
}

/// Unit tests verifying PCAP frame construction limits and error reporting.
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies that `try_build_ethernet_ip_udp_frame` rejects a 65,508-byte payload
    /// (one byte over the IPv4 UDP maximum of 65,507) with `io::ErrorKind::InvalidInput`.
    #[test]
    fn test_try_build_udp_frame_rejects_oversized_payload() {
        // Arrange: build a payload 1 byte above the 65,507-byte IPv4 UDP capacity.
        let cfg = NetworkConfig::default();
        let huge = vec![0xAA; 65_508];
        // Act: attempt fallible Ethernet/IPv4/UDP frame encapsulation.
        let res = PcapWriter::try_build_ethernet_ip_udp_frame(&cfg, 1000, 2000, &huge);
        // Assert: construction fails cleanly with `InvalidInput` instead of truncating or panicking.
        assert!(
            matches!(res, Err(ref err) if err.kind() == io::ErrorKind::InvalidInput),
            "payload > 65507 bytes must fail with InvalidInput, got {res:?}"
        );
    }

    /// Verifies `AUD-017`: PCAP headers serialize in deterministic little-endian byte order
    /// (`[0xd4, 0xc3, 0xb2, 0xa1]`) and `PcapFile::parse` decodes both LE and BE captures.
    #[test]
    #[allow(clippy::expect_used)]
    fn test_aud017_pcap_explicit_little_endian_header_and_be_parse() {
        let writer = PcapWriter::new(LinkType::Ethernet);
        let mut buf = Vec::new();
        writer.write_header(&mut buf).expect("write header");
        writer
            .write_packet(&mut buf, 10, 20, &[1, 2, 3])
            .expect("write packet");
        // Verify deterministic little-endian magic on wire regardless of host endianness.
        assert_eq!(buf.get(0..4), Some([0xd4, 0xc3, 0xb2, 0xa1].as_slice()));
        let parsed = PcapFile::parse(&buf).expect("parse LE");
        assert_eq!(parsed.magic, magic::TCPDUMP_MICROSECOND);
        assert_eq!(parsed.version_major, 2);
        assert_eq!(parsed.version_minor, 4);
        assert_eq!(parsed.packets.len(), 1);
        assert_eq!(
            parsed.packets.first().map(|p| p.data.as_slice()),
            Some([1u8, 2, 3].as_slice())
        );

        // Verify swapped big-endian PCAP capture decodes cleanly as well.
        let mut be = Vec::new();
        be.extend_from_slice(&magic::TCPDUMP_MICROSECOND.to_be_bytes());
        be.extend_from_slice(&2u16.to_be_bytes());
        be.extend_from_slice(&4u16.to_be_bytes());
        be.extend_from_slice(&0i32.to_be_bytes());
        be.extend_from_slice(&0u32.to_be_bytes());
        be.extend_from_slice(&65_535u32.to_be_bytes());
        be.extend_from_slice(&(LinkType::Ethernet as u32).to_be_bytes());
        be.extend_from_slice(&10u32.to_be_bytes());
        be.extend_from_slice(&20u32.to_be_bytes());
        be.extend_from_slice(&3u32.to_be_bytes());
        be.extend_from_slice(&3u32.to_be_bytes());
        be.extend_from_slice(&[4, 5, 6]);
        let parsed_be = PcapFile::parse(&be).expect("parse BE");
        assert_eq!(parsed_be.version_major, 2);
        assert_eq!(
            parsed_be.packets.first().map(|p| p.data.as_slice()),
            Some([4u8, 5, 6].as_slice())
        );
    }
}
