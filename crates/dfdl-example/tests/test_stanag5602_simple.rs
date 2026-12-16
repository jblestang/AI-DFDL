//! Integration tests for NATO STANAG 5602 (SIMPLE) protocol DFDL parsing.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use dfdl_example::{
    compile_control_schema, compile_link16_schema, compile_simple_schema, infoset_to_xml,
    parse_simple_packet,
};

struct SimplePacketHeader {
    seq: u16,
    src_node: u8,
    src_subnode: u8,
    dst_node: u8,
    dst_subnode: u8,
    packet_type: u8,
    transit_time: u16,
}

fn create_sample_packet_full(hdr: SimplePacketHeader, payload: &[u8]) -> Vec<u8> {
    let total_len = (16 + payload.len()) as u16;
    let packet_size = (((8 + payload.len()) / 2) as u8).max(4);
    let mut buf = Vec::with_capacity(total_len as usize);
    buf.push(0x49); // Sync 1 (0x49 = 'I', 73)
    buf.push(0x36); // Sync 2 (0x36 = '6', 54)
    buf.extend_from_slice(&total_len.to_le_bytes()); // Frame Length LE
    buf.extend_from_slice(&hdr.seq.to_le_bytes()); // Sequence Number LE
    buf.push(hdr.src_node); // Source Node ID
    buf.push(hdr.src_subnode); // Source Subnode ID
    buf.push(hdr.dst_node); // Destination Node ID
    buf.push(hdr.dst_subnode); // Destination Subnode ID
    buf.push(packet_size); // Packet Size in 16-bit words
    buf.push(hdr.packet_type); // Packet Type (1 = Link 16, 61 = Control)
    buf.extend_from_slice(&hdr.transit_time.to_le_bytes()); // Transit Time LE
    buf.extend_from_slice(payload); // Encapsulated TDL Payload
    let mut csum: u16 = 0;
    for &b in &buf {
        csum = csum.wrapping_add(b as u16);
    }
    buf.extend_from_slice(&csum.to_le_bytes()); // Frame Checksum LE
    buf
}

fn create_sample_packet(seq: u16, packet_type: u8, payload: &[u8]) -> Vec<u8> {
    let subnode = if packet_type == 1 { 206 } else { 6 };
    create_sample_packet_full(
        SimplePacketHeader {
            seq,
            src_node: 1,
            src_subnode: subnode,
            dst_node: 129,
            dst_subnode: 0,
            packet_type,
            transit_time: 10,
        },
        payload,
    )
}

fn create_sample_status_payload() -> Vec<u8> {
    let mut buf = Vec::new();
    buf.push(3);                                    // terminalState = 3 (Synchronized)
    buf.push(12);                                   // syncQuality = 12
    buf.extend_from_slice(&127u16.to_be_bytes());   // netNumber = 127
    buf.extend_from_slice(&200.0f32.to_be_bytes()); // rfPowerWatts = 200.0 W
    buf.push(3);                                    // cryptoState = 3 (Active)
    buf.extend_from_slice(&43.5f32.to_be_bytes());  // latitude = 43.5
    buf.extend_from_slice(&1.5f32.to_be_bytes());   // longitude = 1.5
    buf.extend_from_slice(&1200.0f32.to_be_bytes()); // altitudeMeters = 1200.0
    buf.extend_from_slice(&0u32.to_be_bytes());     // biteStatus = 0 (Operational)
    buf
}

fn create_sample_time_sync_payload() -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(&1_700_000_000_000_000_000u64.to_be_bytes()); // t1
    buf.extend_from_slice(&1_700_000_000_010_000_000u64.to_be_bytes()); // t2
    buf.extend_from_slice(&1_700_000_000_012_000_000u64.to_be_bytes()); // t3
    buf.extend_from_slice(&1_700_000_000_022_000_000u64.to_be_bytes()); // t4
    buf.extend_from_slice(&20_000u32.to_be_bytes());                     // roundTripDelayNanos
    buf.extend_from_slice(&(-1000i64).to_be_bytes());                    // clockOffsetNanos
    buf
}

#[test]
fn test_compile_simple_schema_all_roots() {
    let roots = ["SimplePacket", "SimpleStream"];
    for root in roots {
        let schema = compile_simple_schema(Some(root))
            .unwrap_or_else(|e| panic!("Failed to compile root '{}': {:?}", root, e));
        assert!(schema.root_element_id().0 > 0);
    }
}

#[test]
fn test_compile_and_parse_standalone_link16_schema() {
    let schema = compile_link16_schema(Some("Link16Message")).expect("compile standalone link16 schema");
    assert!(schema.root_element_id().0 > 0);

    let doc = parse_simple_packet(&schema, dfdl_benchmark::data::TEST_MSG_01_DAT).expect("parse pure link16");
    let xml = infoset_to_xml(&doc);
    assert!(xml.contains("<Link16Message>"));
    assert!(xml.contains("<track>"));
    assert!(xml.contains("<source>AG123</source>"));
    assert!(xml.contains("<speed>200</speed>"));
}

#[test]
fn test_compile_and_parse_standalone_control_schema() {
    let schema = compile_control_schema(Some("SimpleTerminalStatus"))
        .expect("compile standalone control schema");
    assert!(schema.root_element_id().0 > 0);

    let payload = create_sample_status_payload();
    let doc = parse_simple_packet(&schema, &payload).expect("parse pure status");
    let xml = infoset_to_xml(&doc);
    assert!(xml.contains("<SimpleTerminalStatus>"));
    assert!(xml.contains("<terminalState>3</terminalState>"));
    assert!(xml.contains("<netNumber>127</netNumber>"));
    assert!(xml.contains("<rfPowerWatts>200</rfPowerWatts>"));
}

#[test]
fn test_parse_stanag5602_simple_link16_packet() {
    let schema = compile_simple_schema(Some("SimplePacket")).expect("compile schema");

    // Authentic Link 16 J3.2 Air Track Message (64 bytes) encapsulated in STANAG 5602 (packetType = 1)
    let link16_track_payload = dfdl_benchmark::data::TEST_MSG_01_DAT;
    assert_eq!(link16_track_payload.len(), 64);

    let packet = create_sample_packet(42, 1, link16_track_payload);
    assert_eq!(packet.len(), 16 + 64);

    let doc = parse_simple_packet(&schema, &packet).expect("parse simple packet");
    let xml = infoset_to_xml(&doc);

    // 1. Verify Layer 1 (STANAG 5602 Transport Header)
    assert!(xml.contains("<sync1>73</sync1>"));
    assert!(xml.contains("<sync2>54</sync2>"));
    assert!(xml.contains("<length>80</length>"));
    assert!(xml.contains("<sequenceNumber>42</sequenceNumber>"));
    assert!(xml.contains("<sourceNode>1</sourceNode>"));
    assert!(xml.contains("<sourceSubnode>206</sourceSubnode>"));
    assert!(xml.contains("<destinationNode>129</destinationNode>"));
    assert!(xml.contains("<packetSize>36</packetSize>"));
    assert!(xml.contains("<packetType>1</packetType>"));
    assert!(xml.contains("<transitTime>10</transitTime>"));

    // 2. Verify Layer 2 (Link 16 J3.2 Air Track Message)
    assert!(xml.contains("<link16>"));
    assert!(xml.contains("<track>"));
    assert!(xml.contains("<source>AG123</source>"));
    assert!(xml.contains("<trackNum>UU777</trackNum>"));
    assert!(xml.contains("<course>75</course>"));
    assert!(xml.contains("<speed>200</speed>"));
    assert!(xml.contains("<pointType>W</pointType>"));
    assert!(xml.contains("<quality>A</quality>"));
}

#[test]
fn test_parse_stanag5602_simple_control_status_packet() {
    let schema = compile_simple_schema(Some("SimplePacket")).expect("compile schema");

    let status_payload = create_sample_status_payload();
    // packetType = 61 (SIMPLE Control), subnode = 6 (Status)
    let packet = create_sample_packet_full(
        SimplePacketHeader {
            seq: 1001,
            src_node: 1,
            src_subnode: 6,
            dst_node: 129,
            dst_subnode: 0,
            packet_type: 61,
            transit_time: 5,
        },
        &status_payload,
    );

    let doc = parse_simple_packet(&schema, &packet).expect("parse simple control status");
    let xml = infoset_to_xml(&doc);

    // Verify Layer 1 Header
    assert!(xml.contains("<packetType>61</packetType>"));
    assert!(xml.contains("<sourceSubnode>6</sourceSubnode>"));
    assert!(xml.contains("<sequenceNumber>1001</sequenceNumber>"));

    // Verify Layer 2 Control Status Payload
    assert!(xml.contains("<control>"));
    assert!(xml.contains("<status>"));
    assert!(xml.contains("<terminalState>3</terminalState>"));
    assert!(xml.contains("<syncQuality>12</syncQuality>"));
    assert!(xml.contains("<netNumber>127</netNumber>"));
    assert!(xml.contains("<rfPowerWatts>200</rfPowerWatts>"));
    assert!(xml.contains("<cryptoState>3</cryptoState>"));
    assert!(xml.contains("<latitude>43.5</latitude>"));
    assert!(xml.contains("<longitude>1.5</longitude>"));
    assert!(xml.contains("<altitudeMeters>1200</altitudeMeters>"));
    assert!(xml.contains("<biteStatus>0</biteStatus>"));
}

#[test]
fn test_parse_stanag5602_simple_control_timesync_packet() {
    let schema = compile_simple_schema(Some("SimplePacket")).expect("compile schema");

    let time_sync_payload = create_sample_time_sync_payload();
    // packetType = 61 (SIMPLE Control), subnode = 7 (TimeSync)
    let packet = create_sample_packet_full(
        SimplePacketHeader {
            seq: 1002,
            src_node: 1,
            src_subnode: 7,
            dst_node: 129,
            dst_subnode: 0,
            packet_type: 61,
            transit_time: 5,
        },
        &time_sync_payload,
    );

    let doc = parse_simple_packet(&schema, &packet).expect("parse simple control time sync");
    let xml = infoset_to_xml(&doc);

    assert!(xml.contains("<packetType>61</packetType>"));
    assert!(xml.contains("<sourceSubnode>7</sourceSubnode>"));
    assert!(xml.contains("<control>"));
    assert!(xml.contains("<timeSync>"));
    assert!(xml.contains("<t1TransmitTime>1700000000000000000</t1TransmitTime>"));
    assert!(xml.contains("<roundTripDelayNanos>20000</roundTripDelayNanos>"));
    assert!(xml.contains("<clockOffsetNanos>-1000</clockOffsetNanos>"));
}

#[test]
fn test_stanag5602_simple_stream_parsing() {
    let schema = compile_simple_schema(Some("SimpleStream")).expect("compile stream schema");

    // Packet 1: SIMPLE Native Status Keep-Alive (packetType = 61, subnode = 6)
    let p1 = create_sample_packet_full(
        SimplePacketHeader {
            seq: 1,
            src_node: 1,
            src_subnode: 6,
            dst_node: 129,
            dst_subnode: 0,
            packet_type: 61,
            transit_time: 5,
        },
        &create_sample_status_payload(),
    );
    // Packet 2: Link 16 J3.2 Track message (packetType = 1, subnode = 206)
    let p2 = create_sample_packet_full(
        SimplePacketHeader {
            seq: 2,
            src_node: 1,
            src_subnode: 206,
            dst_node: 129,
            dst_subnode: 0,
            packet_type: 1,
            transit_time: 10,
        },
        dfdl_benchmark::data::TEST_MSG_01_DAT,
    );

    let mut stream_bytes = Vec::new();
    stream_bytes.extend_from_slice(&p1);
    stream_bytes.extend_from_slice(&p2);

    let doc = parse_simple_packet(&schema, &stream_bytes).expect("parse stream");
    let xml = infoset_to_xml(&doc);

    assert!(xml.contains("<sequenceNumber>1</sequenceNumber>"));
    assert!(xml.contains("<terminalState>3</terminalState>"));
    assert!(xml.contains("<sequenceNumber>2</sequenceNumber>"));
    assert!(xml.contains("<source>AG123</source>"));
}

#[test]
fn test_stanag5602_simple_reject_unsupported_tdl() {
    let schema = compile_simple_schema(Some("SimplePacket")).expect("compile schema");
    let payload = [0xDE, 0xAD, 0xBE, 0xEF];

    // Test rejection with packetType = 99 (unsupported)
    let packet_invalid = create_sample_packet(102, 99, &payload);
    let result_1 = parse_simple_packet(&schema, &packet_invalid);
    assert!(
        result_1.is_err(),
        "STANAG 5602 packet with packetType = 99 must be rejected"
    );

    // Test rejection with legacy SISO packetType = 3 (unsupported in strict Wireshark profile)
    let packet_tdl_3 = create_sample_packet(104, 3, &payload);
    let result_3 = parse_simple_packet(&schema, &packet_tdl_3);
    assert!(
        result_3.is_err(),
        "STANAG 5602 packet with legacy packetType = 3 must be rejected"
    );

    // Test rejection with legacy SISO packetType = 0 (unsupported in strict Wireshark profile)
    let packet_tdl_0 = create_sample_packet(105, 0, &payload);
    let result_0 = parse_simple_packet(&schema, &packet_tdl_0);
    assert!(
        result_0.is_err(),
        "STANAG 5602 packet with legacy packetType = 0 must be rejected"
    );
}

#[test]
fn test_stanag5602_simple_facet_restrictions() {
    let schema = compile_simple_schema(Some("SimplePacket")).expect("compile schema");

    let mut checked_fields = 0;
    for term in schema.terms_iter() {
        let constraints = term.validation().and_then(|v| v.constraints.as_deref());
        match term.name.local_name.as_str() {
            "sync1" => {
                assert_eq!(constraints.unwrap().enumeration, vec!["73"]);
                checked_fields += 1;
            }
            "sync2" => {
                assert_eq!(constraints.unwrap().enumeration, vec!["54"]);
                checked_fields += 1;
            }
            "length" => {
                let c = constraints.unwrap();
                assert_eq!(c.min_inclusive.as_deref(), Some("16"));
                assert_eq!(c.max_inclusive.as_deref(), Some("517"));
                checked_fields += 1;
            }
            "sequenceNumber" => {
                let c = constraints.unwrap();
                assert_eq!(c.min_inclusive.as_deref(), Some("0"));
                assert_eq!(c.max_inclusive.as_deref(), Some("65535"));
                checked_fields += 1;
            }
            "sourceNode" => {
                let c = constraints.unwrap();
                assert_eq!(c.min_inclusive.as_deref(), Some("0"));
                assert_eq!(c.max_inclusive.as_deref(), Some("255"));
                checked_fields += 1;
            }
            "sourceSubnode" => {
                let c = constraints.unwrap();
                assert_eq!(c.min_inclusive.as_deref(), Some("0"));
                assert_eq!(c.max_inclusive.as_deref(), Some("255"));
                checked_fields += 1;
            }
            "packetSize" => {
                let c = constraints.unwrap();
                assert_eq!(c.min_inclusive.as_deref(), Some("4"));
                assert_eq!(c.max_inclusive.as_deref(), Some("255"));
                checked_fields += 1;
            }
            "transitTime" => {
                let c = constraints.unwrap();
                assert_eq!(c.min_inclusive.as_deref(), Some("0"));
                assert_eq!(c.max_inclusive.as_deref(), Some("65535"));
                checked_fields += 1;
            }
            _ => {}
        }
    }
    assert_eq!(checked_fields, 8, "All 8 strict facet fields must be present and verified");
}


