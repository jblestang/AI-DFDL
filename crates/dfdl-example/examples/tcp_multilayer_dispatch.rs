//! Demonstrates 2-layer DFDL framing over a live TCP loopback stream using
//! `<xs:import schemaLocation="..."/>` and `dfdl:choiceDispatchKey`:
//! - `protocolId = 0`: `MANAGEMENT` (`urn:dfdl:example:management`)
//! - `protocolId = 1`: `FAKETDL` (`urn:com.owlcyberdefense.fakeTDL`)
//!
//! # Architecture
//! ```text
//!   TcpStream -> TcpPuller (BytePuller) -> MessageStream (dfdl-parser)
//!                                               │
//!                                               ▼  (TcpFrame compiled via SchemaResolver)
//!                              protocolId == 0 ─┴─ protocolId == 1
//!                              mgmt:Management     fakeTDL:fakeTDLType
//! ```
//!
//! Because both Layer 2 schemas are imported directly into the Layer 1 envelope
//! via `<xs:import>`, a single [`MessageStream`] decodes both layers on demand
//! with zero re-parsing and zero `std::io` dependency inside any DFDL library crate.

use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::infoset::ElementState;
use dfdl_core::io::{BytePuller, DisconnectReason, PullResult};
use dfdl_example::infoset_to_xml;
use dfdl_parser::{MessageStream, StreamItem};
use dfdl_schema::SchemaCompiler;

/// Embedded Layer 1 TCP envelope schema (`tcp_multilayer_envelope.dfdl.xsd`).
const ENVELOPE_XSD: &str = include_str!("../schemas/tcp_multilayer_envelope.dfdl.xsd");
/// Embedded Layer 2 MANAGEMENT protocol schema (`tcp_management.dfdl.xsd`).
const MANAGEMENT_XSD: &str = include_str!("../schemas/tcp_management.dfdl.xsd");
/// Fixed 16-bit frame magic header (`0xDF01`).
const FRAME_MAGIC: u16 = 0xDF01;
/// Dispatch key selecting the `MANAGEMENT` Layer 2 protocol.
const PROTO_MANAGEMENT: u8 = 0;
/// Dispatch key selecting the `FAKETDL` Layer 2 protocol.
const PROTO_FAKETDL: u8 = 1;
/// Wire length of a single FakeTDL message (bytes).
const FAKETDL_MSG_LEN: usize = 64;

/// Adapter bridging `std::net::TcpStream` to the `#![no_std]` [`BytePuller`] trait.
struct TcpPuller(TcpStream);

impl BytePuller for TcpPuller {
    /// Reads available bytes from TCP and maps socket errors to [`DisconnectReason`].
    ///
    /// # Arguments
    /// * `dst` - Caller-supplied output slice receiving raw TCP bytes.
    ///
    /// # Returns
    /// [`PullResult::Bytes`] with bytes read, [`PullResult::Eof`] on clean close, or
    /// [`PullResult::Disconnected`] with the classified transport error.
    fn pull(&mut self, dst: &mut [u8]) -> PullResult {
        match self.0.read(dst) {
            // POSIX EOF (`Ok(0)`) maps cleanly to `PullResult::Eof`.
            Ok(0) => PullResult::Eof,
            Ok(n) => PullResult::Bytes(n),
            Err(err) => {
                // Classify OS error kinds without losing disconnection semantics.
                let reason = match err.kind() {
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => {
                        DisconnectReason::Timeout
                    }
                    io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::BrokenPipe => DisconnectReason::PeerReset,
                    io::ErrorKind::UnexpectedEof => DisconnectReason::GracefulEof,
                    _ => DisconnectReason::TransportError(err.raw_os_error().unwrap_or(-1)),
                };
                PullResult::Disconnected(reason)
            }
        }
    }
}

/// Resolves `<xs:import schemaLocation="..."/>` URIs for the 2-layer schema stack.
///
/// Serves the embedded MANAGEMENT schema locally and delegates FakeTDL schema
/// locations (plus `DFDLGeneralFormat.dfdl.xsd`) to `dfdl_benchmark`.
///
/// # Arguments
/// * `location` - Raw URI or relative path from `schemaLocation`.
///
/// # Returns
/// `Some(xml_source)` when recognized, or `None` for unknown schema URIs.
fn resolve_schema_uri(location: &str) -> Option<String> {
    if location.ends_with("tcp_management.dfdl.xsd") {
        return Some(MANAGEMENT_XSD.to_string());
    }
    // Delegate `fakeTDLType.dfdl.xsd` and its transitive includes/imports.
    dfdl_benchmark::resolve_faketdl_schema(location)
}

/// Encodes a Layer 2 `MANAGEMENT` payload (`command`, `nodeId`, `timestampMs`, `detail`).
fn build_management_payload(command: u8, node_id: u16, timestamp_ms: u32, detail: &str) -> Vec<u8> {
    // Truncate ASCII detail defensively to fit the 8-bit `detailLen` field.
    let detail_bytes = detail.as_bytes();
    let detail_len = detail_bytes.len().min(u8::MAX as usize);
    let mut out = Vec::with_capacity(8usize.saturating_add(detail_len));
    // Encode fixed header fields in big-endian network order.
    out.push(command);
    out.extend_from_slice(&node_id.to_be_bytes());
    out.extend_from_slice(&timestamp_ms.to_be_bytes());
    out.push(detail_len as u8);
    // Append detail bytes using safe slicing.
    if let Some(slice) = detail_bytes.get(..detail_len) {
        out.extend_from_slice(slice);
    }
    out
}

/// Wraps any Layer 2 payload inside a 9-byte `TcpFrame` envelope header.
fn build_tcp_frame(protocol_id: u8, sequence: u32, payload: &[u8]) -> Vec<u8> {
    let payload_len = u16::try_from(payload.len()).unwrap_or(u16::MAX);
    let mut out = Vec::with_capacity(9usize.saturating_add(payload.len()));
    // Write `magic`, `protocolId`, `sequence`, and `payloadLength` (big-endian).
    out.extend_from_slice(&FRAME_MAGIC.to_be_bytes());
    out.push(protocol_id);
    out.extend_from_slice(&sequence.to_be_bytes());
    out.extend_from_slice(&payload_len.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// Finds the first child element name under `payload` to report the dispatched Layer 2 branch.
fn dispatched_branch_name(doc: &InfosetDocument) -> Option<&str> {
    let root = doc.root.as_ref()?;
    let mut stack: Vec<&InfosetElement> = vec![root];
    // Iterative DFS avoids recursion when scanning the infoset tree.
    while let Some(elem) = stack.pop() {
        if elem.name.local_name == "payload" {
            // Return the single chosen branch element inside `payload`.
            if let Some(InfosetNode::Element(branch)) = elem.children.first() {
                return Some(branch.name.local_name.as_str());
            }
            return None;
        }
        // Push children in reverse order to visit leftmost descendants first.
        for child in elem.children.iter().rev() {
            let InfosetNode::Element(ce) = child;
            stack.push(ce);
        }
    }
    None
}

/// Extracts the stringified value of a simple element matching `local_name`.
fn find_scalar_display(doc: &InfosetDocument, local_name: &str) -> Option<String> {
    let root = doc.root.as_ref()?;
    let mut stack: Vec<&InfosetElement> = vec![root];
    // Traverse elements depth-first until the requested local name is located.
    while let Some(elem) = stack.pop() {
        if elem.name.local_name == local_name {
            if let ElementState::Value(val) = &elem.state {
                return Some(format!("{val}"));
            }
        }
        for child in elem.children.iter().rev() {
            let InfosetNode::Element(ce) = child;
            stack.push(ce);
        }
    }
    None
}

/// Runs the loopback TCP 2-layer `<xs:import>` + `dfdl:choiceDispatchKey` demo.
///
/// # Flow
/// 1. Compiles `tcp_multilayer_envelope.dfdl.xsd`, resolving both imported Layer 2 schemas.
/// 2. Spawns a loopback TCP server transmitting 6 interleaved MANAGEMENT (`0`) and
///    FAKETDL (`1`) frames with byte-by-byte trickle, mid-frame splits, and coalesced bursts.
/// 3. Decodes every frame through a single [`MessageStream`] and prints the XML infoset.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("=== AI-DFDL TCP 2-Layer Dispatch Example (MANAGEMENT=0, FAKETDL=1) ===\n");

    // 1. Compile the outer schema; <xs:import> pulls in MANAGEMENT and FakeTDL by URI.
    // Pass `Some("TcpFrame")` explicitly to match `dfdl_benchmark::compile_faketdl_schema`
    // (upstream `fakeTDL-base.dfdl.xsd` carries an unused `fakeTDL:fakeTDL` format ref).
    let schema = SchemaCompiler::new()
        .compile_str_with_resolver_and_root(ENVELOPE_XSD, resolve_schema_uri, Some("TcpFrame"))
        .map_err(|e| format!("Schema compilation failed: {e}"))?;
    println!("[1/3] Compiled 2-layer schema with <xs:import> resolver.");

    // 2. Build 6 frames exercising both dispatch keys and TCP fragmentation modes.
    let mgmt_hb = build_tcp_frame(
        PROTO_MANAGEMENT,
        1,
        &build_management_payload(0, 101, 1_000, "HEARTBEAT"),
    );
    let faketdl_track = build_tcp_frame(PROTO_FAKETDL, 2, dfdl_benchmark::data::TEST_MSG_01_DAT);
    let mgmt_status = build_tcp_frame(
        PROTO_MANAGEMENT,
        3,
        &build_management_payload(2, 101, 2_500, "LINK_UP"),
    );
    // Split the 3-message FakeTDL fixture (192 bytes) into 3 individual 64-byte frames.
    let mut coalesced_burst = Vec::new();
    for (idx, chunk) in dfdl_benchmark::data::TEST_FILE_01_DAT
        .as_chunks::<FAKETDL_MSG_LEN>()
        .0
        .iter()
        .enumerate()
    {
        let seq = 4u32.saturating_add(idx as u32);
        coalesced_burst.extend_from_slice(&build_tcp_frame(PROTO_FAKETDL, seq, chunk));
    }

    // 3. Bind a loopback TCP server and stream frames with realistic segmentation.
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let sender = thread::spawn(move || -> io::Result<()> {
        let (mut server, _) = listener.accept()?;
        server.set_nodelay(true)?;
        // Frame 1 (MANAGEMENT): drip 1 byte at a time to exercise pull streaming.
        for &b in &mgmt_hb {
            server.write_all(&[b])?;
            thread::sleep(Duration::from_millis(1));
        }
        // Frame 2 (FAKETDL): split mid-payload across two TCP writes.
        let split = faketdl_track.len() / 2;
        if let (Some(p1), Some(p2)) = (faketdl_track.get(..split), faketdl_track.get(split..)) {
            server.write_all(p1)?;
            thread::sleep(Duration::from_millis(2));
            server.write_all(p2)?;
        }
        // Frame 3 (MANAGEMENT): split mid-header across two writes.
        if let (Some(h1), Some(h2)) = (mgmt_status.get(..4), mgmt_status.get(4..)) {
            server.write_all(h1)?;
            thread::sleep(Duration::from_millis(2));
            server.write_all(h2)?;
        }
        // Frames 4..=6 (FAKETDL Track, Identity, Ack): coalesced into a single TCP write.
        server.write_all(&coalesced_burst)?;
        Ok(())
    });

    // Connect client and consume via the pull-streaming MessageStream API.
    let client = TcpStream::connect(addr)?;
    client.set_nodelay(true)?;
    let mut stream = MessageStream::new(&schema, TcpPuller(client));
    println!("[2/3] Streaming 6 interleaved frames over loopback TCP {addr}...\n");

    loop {
        match stream
            .next_document()
            .map_err(|e| format!("Stream parse failed: {e}"))?
        {
            StreamItem::Message((doc, _errs)) => {
                let seq = find_scalar_display(&doc, "sequence").unwrap_or_default();
                let proto = find_scalar_display(&doc, "protocolId").unwrap_or_default();
                let branch = dispatched_branch_name(&doc).unwrap_or("unknown");
                println!("--- Frame seq={seq} protocolId={proto} -> branch=<{branch}> ---");
                println!("{}\n", infoset_to_xml(&doc));
            }
            StreamItem::Disconnected(report) => {
                println!(
                    "[3/3] Disconnected ({:?}) after {} messages ({} bytes, {} trailing).",
                    report.reason,
                    report.messages_decoded,
                    report.total_bytes_consumed,
                    report.trailing_bytes
                );
                break;
            }
            StreamItem::TruncatedDisconnect { report, error } => {
                return Err(format!(
                    "Unexpected truncated disconnect ({:?}, {} trailing bytes): {error}",
                    report.reason, report.trailing_bytes
                )
                .into());
            }
        }
    }

    // Propagate any sender thread I/O error cleanly.
    sender.join().map_err(|_| "sender thread panicked")??;
    Ok(())
}
