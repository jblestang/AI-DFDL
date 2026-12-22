//! Demonstrates parsing, validation, XML dump, and latency benchmarking
//! of the NATO STANAG 5602: Standard Interface for Multiple Platform Link Evaluation (SIMPLE) protocol.
//!
//! # Protocol Overview
//! NATO STANAG 5602 (SIMPLE) provides standard IP (UDP/TCP) encapsulation for military Tactical Data Links
//! including Link 16 (TADIL J), Link 11 (TADIL A/B), Link 22, and Variable Message Format (VMF).
//! It is used in operational command & control (C2) gateways, simulation environments (DIS/HLA),
//! and interoperability testing benches across NATO forces.

use std::time::Instant;

use dfdl_core::error::DFDLResult;
use dfdl_example::{compile_simple_schema, infoset_to_xml, parse_simple_packet};

struct SimplePacketHeader {
    seq: u16,
    src_node: u8,
    src_subnode: u8,
    dst_node: u8,
    dst_subnode: u8,
    packet_type: u8,
    transit_time: u16,
}

/// Builds a binary STANAG 5602 SIMPLE packet given header fields and payload.
fn build_simple_packet(hdr: SimplePacketHeader, payload: &[u8]) -> Vec<u8> {
    let total_len = 16usize.saturating_add(payload.len()) as u16;
    let packet_size = ((8usize
        .saturating_add(payload.len())
        .checked_div(2)
        .unwrap_or(0)) as u8)
        .max(4);
    let mut buf = Vec::with_capacity(total_len as usize);
    // 0. Synchronization Header (2 bytes: 0x49 = 'I', 0x36 = '6')
    buf.push(0x49);
    buf.push(0x36);
    // 1. Frame Length (2 bytes LE)
    buf.extend_from_slice(&total_len.to_le_bytes());
    // 2. Sequence Number (2 bytes LE)
    buf.extend_from_slice(&hdr.seq.to_le_bytes());
    // 3. Source and Destination Nodes/Subnodes (4 bytes)
    buf.push(hdr.src_node);
    buf.push(hdr.src_subnode);
    buf.push(hdr.dst_node);
    buf.push(hdr.dst_subnode);
    // 4. Packet Size in 16-bit words (1 byte)
    buf.push(packet_size);
    // 5. Packet Type (1 byte: 1=Link 16, 61=Control/Status)
    buf.push(hdr.packet_type);
    // 6. Transit Time (2 bytes LE)
    buf.extend_from_slice(&hdr.transit_time.to_le_bytes());
    // 7. Encapsulated TDL Payload Data
    buf.extend_from_slice(payload);
    // 8. Frame Checksum (2 bytes LE)
    let mut csum: u16 = 0;
    for &b in &buf {
        csum = csum.wrapping_add(b as u16);
    }
    buf.extend_from_slice(&csum.to_le_bytes());
    buf
}

fn main() -> DFDLResult<()> {
    println!("================================================================================");
    println!("       NATO STANAG 5602: SIMPLE Protocol DFDL Parser & Benchmark                ");
    println!("       Standard Interface for Multiple Platform Link Evaluation                 ");
    println!("================================================================================\n");

    // 1. Compile Schema
    println!("[1/4] Compiling STANAG 5602 SIMPLE DFDL schema...");
    let t0 = Instant::now();
    let schema = compile_simple_schema(Some("SimplePacket"))?;
    println!(
        "      Schema compiled successfully in {:.2} ms\n",
        t0.elapsed().as_secs_f64() * 1000.0
    );

    // 2. Synthesize authentic NATO Tactical Data Link & SIMPLE Control sample packets
    println!("[2/4] Generating authentic Tactical Data Link & SIMPLE Control sample packets...");

    // Sample A: Link 16 J3.2 Air Track message encapsulated in STANAG 5602 (packetType = 1)
    let link16_j32_air_track_payload = dfdl_benchmark::data::TEST_MSG_01_DAT;
    let packet_air_track = build_simple_packet(
        SimplePacketHeader {
            seq: 1001,        // Sequence #1001
            src_node: 1,      // Source Node: C2 Frigate
            src_subnode: 206, // Source Subnode: Link 16 standard
            dst_node: 129,    // Destination: Broadcast
            dst_subnode: 0,   // Destination Subnode
            packet_type: 1,   // Packet Type: Link 16 (STANAG 5516 / FakeTDL)
            transit_time: 10, // Transit Time: 10 ms
        },
        link16_j32_air_track_payload,
    );
    println!(
        "      Packet A: Link 16 J3.2 Air Track         (packetType = 1, {} bytes)",
        packet_air_track.len()
    );

    // Sample B: Native SIMPLE Radio Terminal Status / Keep-Alive (packetType = 61, subnode = 6)
    let mut status_payload = Vec::new();
    status_payload.push(3); // terminalState = Synchronized
    status_payload.push(12); // syncQuality = 12
    status_payload.extend_from_slice(&127u16.to_be_bytes()); // netNumber = 127
    status_payload.extend_from_slice(&200.0f32.to_be_bytes()); // rfPowerWatts = 200.0 W
    status_payload.push(3); // cryptoState = Active
    status_payload.extend_from_slice(&43.5f32.to_be_bytes()); // latitude = 43.5
    status_payload.extend_from_slice(&1.5f32.to_be_bytes()); // longitude = 1.5
    status_payload.extend_from_slice(&1200.0f32.to_be_bytes()); // altitudeMeters = 1200.0
    status_payload.extend_from_slice(&0u32.to_be_bytes()); // biteStatus = 0 (Operational)
    let packet_status = build_simple_packet(
        SimplePacketHeader {
            seq: 1002,
            src_node: 1,
            src_subnode: 6, // Subnode: Status (6)
            dst_node: 129,
            dst_subnode: 0,
            packet_type: 61, // Packet Type: Native SIMPLE Control (61)
            transit_time: 5,
        },
        &status_payload,
    );
    println!(
        "      Packet B: Native SIMPLE Terminal Status (packetType = 61, {} bytes)",
        packet_status.len()
    );

    // Sample C: Unsupported Frame (packetType = 99) -> Must be rejected cleanly
    let packet_invalid_tdl = build_simple_packet(
        SimplePacketHeader {
            seq: 1003,
            src_node: 1,
            src_subnode: 0,
            dst_node: 129,
            dst_subnode: 0,
            packet_type: 99, // Packet Type: Unsupported
            transit_time: 5,
        },
        &[0xAA, 0xBB, 0xCC, 0xDD],
    );
    println!(
        "      Packet C: Unsupported Frame              (packetType = 99, {} bytes)",
        packet_invalid_tdl.len()
    );

    // 3. Parse with ParserEngine and Print XML Infosets
    println!("\n[3/4] Parsing packets with DFDL ParserEngine and generating XML infosets...");
    let doc_a = parse_simple_packet(&schema, &packet_air_track)?;
    let xml_a = infoset_to_xml(&doc_a);
    println!(
        "--- [Packet A: STANAG 5602 Link 16 XML Infoset] ---\n{}",
        xml_a
    );

    let doc_b = parse_simple_packet(&schema, &packet_status)?;
    let xml_b = infoset_to_xml(&doc_b);
    println!(
        "--- [Packet B: STANAG 5602 Native Control Status XML Infoset] ---\n{}",
        xml_b
    );

    // Verify rejection of Packet C
    println!("      Testing rejection of Packet C (tdlType = 1)...");
    match parse_simple_packet(&schema, &packet_invalid_tdl) {
        Ok(_) => {
            return Err(dfdl_core::error::DFDLError::new_static(
                dfdl_core::error::DFDLErrorKind::Parse,
                "Packet C should have been rejected",
            ));
        }
        Err(e) => println!(
            "      [EXPECTED REJECTION] Packet C rejected cleanly: {}",
            e
        ),
    }

    // 4. Benchmark Performance
    println!("\n[4/4] Benchmarking decoding latency across 10,000 iterations...");
    const ITERS: usize = 10_000;

    // Warmup
    for _ in 0..500 {
        let _ = parse_simple_packet(&schema, &packet_air_track)?;
    }

    let t_start = Instant::now();
    for _ in 0..ITERS {
        let doc = parse_simple_packet(&schema, &packet_air_track)?;
        std::hint::black_box(doc);
    }
    let elapsed = t_start.elapsed();
    let per_pkt_ns = elapsed.as_nanos() as f64 / ITERS as f64;
    let mpps = (ITERS as f64 / elapsed.as_secs_f64()) / 1_000_000.0;
    let mbit_s =
        (ITERS as f64 * packet_air_track.len() as f64 * 8.0 / elapsed.as_secs_f64()) / 1_000_000.0;

    println!("================================================================================");
    println!("       STANAG 5602 (SIMPLE) Latency Benchmark Results                           ");
    println!("================================================================================");
    println!("  • Total Iterations     : {}", ITERS);
    println!("  • Elapsed Time         : {:.2?}", elapsed);
    println!("  • Decoding Latency     : {:.2} ns / packet", per_pkt_ns);
    println!(
        "  • Packet Throughput    : {:.2} Million packets / sec",
        mpps
    );
    println!("  • Network Wire Rate    : {:.2} Mbit / sec", mbit_s);
    println!("================================================================================\n");

    Ok(())
}
