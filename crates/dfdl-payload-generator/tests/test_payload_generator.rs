//! Integration tests for `dfdl-payload-generator`.
//!
//! Tests exhaustiveness generation, syntactic mutations, semantic mutations,
//! and standard PCAP Ethernet/IPv4/UDP packet encapsulation.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::io::{BitOrder, BitReader, ByteOrder, SliceByteSource};
use dfdl_example::{compile_control_schema, compile_simple_schema};
use dfdl_parser::ParserEngine;
use dfdl_payload_generator::{
    stanag5602_wire_fixup, NetworkConfig, PayloadGenerator, PayloadMode, PcapFile, SemanticAnomaly,
    SyntaxAnomaly, TransportProtocol,
};

#[test]
fn test_valid_payload_generation_simple_control() {
    let schema = compile_control_schema(Some("SimpleTerminalStatus"))
        .expect("compile stanag5602 control schema");
    let mut generator = PayloadGenerator::new(&schema, 42);

    let payload = generator
        .generate_valid()
        .expect("generate valid simple control payload");

    assert!(
        !payload.bytes.is_empty(),
        "Generated payload must not be empty"
    );
    assert!(
        payload.description.contains("Valid"),
        "Payload must be described as valid"
    );

    // Verify parsing of the generated payload
    let source = SliceByteSource::new(payload.bytes.as_slice());
    let mut reader = BitReader::new(
        source,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut parser = ParserEngine::new(&schema, &mut reader);
    let parse_res = parser.parse_document();
    assert!(
        parse_res.is_ok(),
        "Generated valid payload must parse cleanly: {:?}",
        parse_res.err()
    );
}

#[test]
fn test_valid_payload_generation_stanag5602_simple() {
    let schema = compile_simple_schema(Some("SimplePacket"))
        .expect("compile stanag5602 simple packet schema");
    let mut generator =
        PayloadGenerator::new(&schema, 12345).with_post_processor(stanag5602_wire_fixup);

    let payload = generator
        .generate_valid()
        .expect("generate valid simple packet");
    assert!(
        payload.bytes.len() >= 16,
        "Frame must be at least 16 bytes (14 header + 2 checksum)"
    );
    assert_eq!(
        payload.bytes[0], 0x49,
        "Byte 0 must be 0x49 ('I') for Wireshark SIMPLE sync"
    );
    assert_eq!(
        payload.bytes[1], 0x36,
        "Byte 1 must be 0x36 ('6') for Wireshark SIMPLE sync"
    );

    // Wireshark length field check: bytes[2..4] (uint16 LE) == total frame length
    let frame_len = u16::from_le_bytes([payload.bytes[2], payload.bytes[3]]);
    assert_eq!(
        frame_len as usize,
        payload.bytes.len(),
        "Frame length field must match total frame length"
    );

    // Wireshark packet_size check: byte 10 >= 4 (words)
    let packet_size_words = payload.bytes[10];
    assert!(
        packet_size_words >= 4,
        "Packet size words must be >= 4 (>= 8 bytes)"
    );

    // Wireshark checksum check: last 2 bytes LE == sum of previous bytes
    let csum_offset = payload.bytes.len() - 2;
    let expected_csum =
        u16::from_le_bytes([payload.bytes[csum_offset], payload.bytes[csum_offset + 1]]);
    let mut actual_csum: u16 = 0;
    for &b in &payload.bytes[..csum_offset] {
        actual_csum = actual_csum.wrapping_add(b as u16);
    }
    assert_eq!(
        expected_csum, actual_csum,
        "Frame checksum must equal additive sum of previous bytes"
    );

    assert_eq!(payload.mode, PayloadMode::Valid);
}

#[test]
fn test_syntactic_anomalies_truncation() {
    let schema = compile_control_schema(Some("SimpleTerminalStatus"))
        .expect("compile stanag5602 control schema");
    let mut generator = PayloadGenerator::new(&schema, 777);

    let valid_payload = generator.generate_valid().expect("valid payload");
    assert!(valid_payload.bytes.len() > 4);

    let cut_bytes = 4;
    let anomaly = generator
        .generate_syntax_anomaly(SyntaxAnomaly::Truncated { cut_bytes })
        .expect("generate truncated syntax anomaly");

    assert_eq!(
        anomaly.bytes.len(),
        valid_payload.bytes.len().saturating_sub(cut_bytes)
    );
    assert_eq!(
        anomaly.mode,
        PayloadMode::SyntaxAnomaly(SyntaxAnomaly::Truncated { cut_bytes })
    );

    // Parsing truncated payload must fail with premature EOF or unexpected end
    let source = SliceByteSource::new(anomaly.bytes.as_slice());
    let mut reader = BitReader::new(
        source,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut parser = ParserEngine::new(&schema, &mut reader);
    let res = parser.parse_document();
    assert!(res.is_err(), "Truncated payload should fail parsing");
}

#[test]
fn test_syntactic_anomalies_trailing_garbage() {
    let schema = compile_control_schema(Some("SimpleTerminalStatus"))
        .expect("compile stanag5602 control schema");
    let mut generator = PayloadGenerator::new(&schema, 888);

    let valid_len = generator.generate_valid().expect("valid").bytes.len();
    let anomaly = generator
        .generate_syntax_anomaly(SyntaxAnomaly::TrailingGarbage { garbage_bytes: 6 })
        .expect("generate trailing garbage anomaly");

    assert_eq!(anomaly.bytes.len(), valid_len + 6);
    assert_eq!(
        anomaly.mode,
        PayloadMode::SyntaxAnomaly(SyntaxAnomaly::TrailingGarbage { garbage_bytes: 6 })
    );
}

#[test]
fn test_syntactic_anomalies_declared_length_mismatch() {
    let schema = compile_control_schema(Some("SimpleTerminalStatus"))
        .expect("compile stanag5602 control schema");
    let mut generator = PayloadGenerator::new(&schema, 999);

    let anomaly = generator
        .generate_syntax_anomaly(SyntaxAnomaly::DeclaredLengthMismatch {
            field_offset: 0,
            field_width: 2,
            delta: 50,
        })
        .expect("generate length mismatch anomaly");

    assert!(!anomaly.bytes.is_empty());
}

#[test]
fn test_syntactic_anomalies_bit_misalignment() {
    let schema = compile_control_schema(Some("SimpleTerminalStatus"))
        .expect("compile stanag5602 control schema");
    let mut generator = PayloadGenerator::new(&schema, 101);

    let anomaly = generator
        .generate_syntax_anomaly(SyntaxAnomaly::BitMisaligned { extra_bits: 3 })
        .expect("generate bit misaligned anomaly");

    assert!(!anomaly.bytes.is_empty());
}

#[test]
fn test_semantic_anomalies_wrong_enum() {
    let schema = compile_control_schema(Some("SimpleTerminalStatus"))
        .expect("compile stanag5602 control schema");
    let mut generator = PayloadGenerator::new(&schema, 202);

    let enums = generator.analysis().enum_fields.clone();
    if let Some(target) = enums.first() {
        let anomaly_def = SemanticAnomaly::WrongEnum {
            target_name: target.name.clone(),
            invalid_value: "999".to_string(),
        };
        let anomaly = generator
            .generate_semantic_anomaly(anomaly_def.clone())
            .expect("generate wrong enum anomaly");

        assert!(!anomaly.bytes.is_empty());
        assert_eq!(anomaly.mode, PayloadMode::SemanticAnomaly(anomaly_def));
    }
}

#[test]
fn test_semantic_anomalies_facet_out_of_bounds() {
    let schema = compile_control_schema(Some("SimpleTerminalStatus"))
        .expect("compile stanag5602 control schema");
    let mut generator = PayloadGenerator::new(&schema, 303);

    let bounds = generator.analysis().bounded_fields.clone();
    if let Some(target) = bounds.first() {
        let anomaly_def = SemanticAnomaly::FacetOutOfBounds {
            target_name: target.name.clone(),
            invalid_value: DfdlValue::UnsignedByte(255),
        };
        let anomaly = generator
            .generate_semantic_anomaly(anomaly_def.clone())
            .expect("generate facet out of bounds anomaly");

        assert!(!anomaly.bytes.is_empty());
        assert_eq!(anomaly.mode, PayloadMode::SemanticAnomaly(anomaly_def));
    }
}

#[test]
fn test_syntactic_anomalies_wrong_dispatch_key() {
    let schema = compile_control_schema(Some("SimpleTerminalStatus"))
        .expect("compile stanag5602 control schema");
    let mut generator = PayloadGenerator::new(&schema, 404);

    let disc_name = generator
        .analysis()
        .find_choice_discriminators()
        .first()
        .map(|(name, _)| name.clone())
        .unwrap_or_else(|| {
            generator
                .analysis()
                .all_elements
                .first()
                .map(|e| e.name.clone())
                .unwrap_or_else(|| "element".to_string())
        });

    let anomaly_def = SyntaxAnomaly::WrongDispatchKey {
        discriminator_name: disc_name,
        invalid_key: DfdlValue::UnsignedShort(9999),
    };
    let anomaly = generator
        .generate_syntax_anomaly(anomaly_def.clone())
        .expect("generate wrong dispatch key anomaly");

    assert!(!anomaly.bytes.is_empty());
    assert_eq!(anomaly.mode, PayloadMode::SyntaxAnomaly(anomaly_def));
}

#[test]
fn test_semantic_anomalies_wrong_constant_value() {
    let schema = compile_control_schema(Some("SimpleTerminalStatus"))
        .expect("compile stanag5602 control schema");
    let mut generator = PayloadGenerator::new(&schema, 405);

    let (field, expected_val) = generator
        .analysis()
        .find_constant_fields()
        .into_iter()
        .next()
        .unwrap_or_else(|| {
            (
                generator.analysis().all_elements.first().cloned().unwrap(),
                DfdlValue::UnsignedByte(1),
            )
        });

    let anomaly_def = SemanticAnomaly::WrongConstantValue {
        target_name: field.name,
        expected_value: expected_val,
        invalid_value: DfdlValue::UnsignedByte(254),
    };
    let anomaly = generator
        .generate_semantic_anomaly(anomaly_def.clone())
        .expect("generate wrong constant value anomaly");

    assert!(!anomaly.bytes.is_empty());
    assert_eq!(anomaly.mode, PayloadMode::SemanticAnomaly(anomaly_def));
}

#[test]
fn test_exhaustive_suite_coverage() {
    let schema = compile_control_schema(Some("SimpleTerminalStatus"))
        .expect("compile stanag5602 control schema");
    let mut generator = PayloadGenerator::new(&schema, 505);

    let suite = generator
        .generate_exhaustive_suite()
        .expect("generate exhaustive test suite");

    assert!(!suite.is_empty(), "Exhaustive suite must contain payloads");

    let has_valid = suite.iter().any(|p| matches!(p.mode, PayloadMode::Valid));
    let has_syntax = suite
        .iter()
        .any(|p| matches!(p.mode, PayloadMode::SyntaxAnomaly(_)));
    let has_semantic = suite
        .iter()
        .any(|p| matches!(p.mode, PayloadMode::SemanticAnomaly(_)));

    assert!(has_valid, "Suite must contain valid payloads");
    assert!(has_syntax, "Suite must contain syntactic invalid payloads");
    assert!(has_semantic, "Suite must contain semantic invalid payloads");
}

#[test]
fn test_pcap_serialization_and_parsing() {
    let pcap_writer = dfdl_payload_generator::PcapWriter::default();
    let net_cfg = NetworkConfig::default();
    let transport = TransportProtocol::default();

    let payload1 = b"HELLO_DFDL_WORLD";
    let payload2 = b"ANOTHER_PACKET_ANOMALY";

    let mut raw_pcap = Vec::new();
    pcap_writer
        .write_header(&mut raw_pcap)
        .expect("write header");
    pcap_writer
        .write_encapsulated_packet(&mut raw_pcap, 100, 0, &net_cfg, &transport, payload1)
        .expect("write p1");
    pcap_writer
        .write_encapsulated_packet(&mut raw_pcap, 100, 10_000, &net_cfg, &transport, payload2)
        .expect("write p2");

    assert!(!raw_pcap.is_empty());

    // Parse back the PCAP
    let parsed = PcapFile::parse(&raw_pcap).expect("parse PCAP bytes");
    assert_eq!(parsed.packets.len(), 2);

    // Verify PCAP global header
    assert_eq!(parsed.magic, 0xa1b2c3d4);
    assert_eq!(parsed.version_major, 2);
    assert_eq!(parsed.version_minor, 4);
    assert_eq!(parsed.link_type, 1); // LINKTYPE_ETHERNET

    // Verify packet 1
    let p1 = &parsed.packets[0];
    assert_eq!(p1.data.len(), 14 + 20 + 8 + payload1.len());
    let udp_payload1 = p1.extract_udp_payload().expect("extract UDP payload 1");
    assert_eq!(udp_payload1, payload1);

    // Verify packet 2
    let p2 = &parsed.packets[1];
    let udp_payload2 = p2.extract_udp_payload().expect("extract UDP payload 2");
    assert_eq!(udp_payload2, payload2);
}

#[test]
fn test_export_exhaustive_suite_to_pcap() {
    let schema = compile_control_schema(Some("SimpleTerminalStatus"))
        .expect("compile stanag5602 control schema");
    let mut generator = PayloadGenerator::new(&schema, 606);

    let suite = generator
        .generate_exhaustive_suite()
        .expect("generate exhaustive test suite");

    let net_cfg = NetworkConfig::default();
    let transport = TransportProtocol::default();

    let pcap_bytes = generator
        .export_pcap_bytes(&suite, &net_cfg, &transport)
        .expect("export suite to PCAP");

    let parsed = PcapFile::parse(&pcap_bytes).expect("parse exported PCAP");
    assert_eq!(parsed.packets.len(), suite.len());

    for (i, pcap_pkt) in parsed.packets.iter().enumerate() {
        let extracted = pcap_pkt.extract_udp_payload().expect("extract UDP payload");
        assert_eq!(extracted, suite[i].bytes);
    }
}

#[test]
fn test_generate_valid_suite() {
    let schema = compile_control_schema(Some("SimpleTerminalStatus"))
        .expect("compile stanag5602 control schema");
    let mut generator = PayloadGenerator::new(&schema, 808);

    let valid_suite = generator
        .generate_valid_suite()
        .expect("generate valid suite");

    assert!(!valid_suite.is_empty(), "Valid suite must not be empty");
    assert!(
        valid_suite
            .iter()
            .all(|p| matches!(p.mode, PayloadMode::Valid)),
        "All payloads in valid suite must be strictly Valid"
    );

    // Verify every payload in the valid suite parses without errors
    for (i, p) in valid_suite.iter().enumerate() {
        let source = SliceByteSource::new(p.bytes.as_slice());
        let mut reader = BitReader::new(
            source,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let parse_res = parser.parse_document();
        assert!(
            parse_res.is_ok(),
            "Payload #{} ({}) must parse cleanly: {:?}",
            i,
            p.name,
            parse_res.err()
        );
    }
}

#[test]
fn test_export_valid_pcap_bytes() {
    let schema = compile_control_schema(Some("SimpleTerminalStatus"))
        .expect("compile stanag5602 control schema");
    let mut generator = PayloadGenerator::new(&schema, 909);

    let net_cfg = NetworkConfig::default();
    let transport = TransportProtocol::default();

    // Export 5 purely valid packets to PCAP
    let pcap_bytes = generator
        .export_valid_pcap_bytes(5, &net_cfg, &transport)
        .expect("export valid PCAP bytes");

    let parsed = PcapFile::parse(&pcap_bytes).expect("parse valid PCAP");
    assert_eq!(parsed.packets.len(), 5);

    // Verify all 5 packets extract UDP payloads that parse cleanly
    for (i, pkt) in parsed.packets.iter().enumerate() {
        let udp_data = pkt.extract_udp_payload().expect("extract UDP payload");
        let source = SliceByteSource::new(udp_data);
        let mut reader = BitReader::new(
            source,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut parser = ParserEngine::new(&schema, &mut reader);
        assert!(
            parser.parse_document().is_ok(),
            "Packet #{} extracted from valid PCAP must parse cleanly",
            i
        );
    }
}

#[test]
fn test_generation_limits_message_count() {
    let schema = compile_control_schema(Some("SimpleTerminalStatus"))
        .expect("compile stanag5602 control schema");
    let mut generator = PayloadGenerator::new(&schema, 1001).with_max_messages(3);

    // Sequence request for 10 packets should be capped at 3
    let seq = generator
        .generate_valid_sequence(10)
        .expect("generate sequence");
    assert_eq!(seq.len(), 3, "Message count must be strictly capped at 3");

    // PCAP capture request should also respect message limit
    let net_cfg = NetworkConfig::default();
    let transport = TransportProtocol::default();
    let mut pcap_buf = Vec::new();
    let report = generator
        .write_valid_pcap(&mut pcap_buf, 10, &net_cfg, &transport)
        .expect("write valid PCAP");

    assert_eq!(report.message_count, 3);
    assert!(report.reached_message_limit);

    let parsed = PcapFile::parse(&pcap_buf).expect("parse capped PCAP");
    assert_eq!(parsed.packets.len(), 3);
}

#[test]
fn test_generation_limits_max_total_size() {
    let schema = compile_control_schema(Some("SimpleTerminalStatus"))
        .expect("compile stanag5602 control schema");

    // Set a strict max size budget of 250 bytes
    // (PCAP header = 24 bytes, per packet ~ 16 + 42 + 28 = 86 bytes, so ~2 packets should fit)
    let max_budget = 250;
    let mut generator = PayloadGenerator::new(&schema, 1002).with_max_total_size(max_budget);

    let net_cfg = NetworkConfig::default();
    let transport = TransportProtocol::default();
    let mut pcap_buf = Vec::new();
    let report = generator
        .write_valid_pcap(&mut pcap_buf, 100, &net_cfg, &transport)
        .expect("write constrained PCAP");

    assert!(
        pcap_buf.len() <= max_budget,
        "PCAP size {} must be <= max budget {}",
        pcap_buf.len(),
        max_budget
    );
    assert!(report.total_bytes <= max_budget);
    assert!(report.reached_size_limit);
    assert!(
        report.message_count > 0,
        "At least one packet should fit within 250 bytes"
    );

    let parsed = PcapFile::parse(&pcap_buf).expect("parse size-constrained PCAP");
    assert_eq!(parsed.packets.len(), report.message_count);
}

#[test]
fn test_generation_limits_max_payload_size() {
    let schema = compile_control_schema(Some("SimpleTerminalStatus"))
        .expect("compile stanag5602 control schema");

    let max_len = 12;
    let mut generator = PayloadGenerator::new(&schema, 1003).with_max_payload_size(max_len);

    let payload = generator.generate_valid().expect("generate payload");
    assert!(
        payload.bytes.len() <= max_len,
        "Payload length {} must be <= {}",
        payload.bytes.len(),
        max_len
    );
}

#[test]
fn test_generation_limits_budget_smaller_than_single_packet() {
    let schema = compile_control_schema(Some("SimpleTerminalStatus"))
        .expect("compile stanag5602 control schema");

    // Budget of 50 bytes: PCAP global header is 24 bytes, UDP packet is ~86 bytes.
    // 0 packets can fit, so report.reached_size_limit must be true, message_count == 0.
    let mut generator = PayloadGenerator::new(&schema, 1004).with_max_total_size(50);

    let net_cfg = NetworkConfig::default();
    let transport = TransportProtocol::default();
    let mut pcap_buf = Vec::new();
    let report = generator
        .write_exhaustive_pcap(&mut pcap_buf, 50, &net_cfg, &transport)
        .expect("write budget-constrained PCAP");

    assert_eq!(report.message_count, 0);
    assert!(report.reached_size_limit);
    assert!(!report.reached_message_limit);
    assert_eq!(report.total_bytes, 24);
    assert_eq!(pcap_buf.len(), 24);
}

#[test]
fn test_write_exhaustive_pcap_cycling() {
    let schema = compile_control_schema(Some("SimpleTerminalStatus"))
        .expect("compile stanag5602 control schema");

    // Request 50 packets cycling through the exhaustive suite
    let mut generator = PayloadGenerator::new(&schema, 1005);
    let net_cfg = NetworkConfig::default();
    let transport = TransportProtocol::default();
    let mut pcap_buf = Vec::new();
    let report = generator
        .write_exhaustive_pcap(&mut pcap_buf, 50, &net_cfg, &transport)
        .expect("write cycled exhaustive PCAP");

    assert_eq!(report.message_count, 50);
    assert!(report.reached_message_limit);
    assert!(!report.reached_size_limit);

    let parsed = PcapFile::parse(&pcap_buf).expect("parse cycled PCAP");
    assert_eq!(parsed.packets.len(), 50);
}

#[test]
fn test_generic_i6_payload_not_corrupted_and_cyclic_schema_safe() {
    use dfdl_core::error::DFDLResult;
    use dfdl_core::infoset::value::DfdlSimpleType;
    use dfdl_core::types::QName;
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_hir::ir::{CompiledElement, CompiledSequence, ResolvedProperties, TermKind};
    use dfdl_sir::types::{LengthKind, Representation};

    // 1. Generic fixed-string payload beginning with "I6" must not have STANAG fixup applied.
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="ASCII" lengthKind="explicit"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="Msg">
            <xs:complexType><xs:sequence>
                <xs:element name="tag" type="xs:string" dfdl:length="2" dfdl:default="I6"/>
                <xs:element name="body" type="xs:string" dfdl:length="16"/>
                <xs:element name="amt" type="xs:decimal" dfdl:length="4"/>
            </xs:sequence></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Simpler check via direct schema builder + ValidPayloadBuilder: cyclic complex sequence + generic "I6" tag
    let mut sb = SchemaBuilder::new();
    let tag_props = ResolvedProperties {
        representation: Representation::Text,
        length_kind: LengthKind::Explicit,
        length: Some(2),
        ..Default::default()
    };
    let body_props = ResolvedProperties {
        representation: Representation::Text,
        length_kind: LengthKind::Explicit,
        length: Some(14),
        ..Default::default()
    };
    let dec_props = ResolvedProperties {
        representation: Representation::Text,
        length_kind: LengthKind::Explicit,
        length: Some(4),
        ..Default::default()
    };
    let tag_id = sb
        .add_term_with_props(
            QName::local("tag"),
            TermKind::Element(CompiledElement {
                name: QName::local("tag"),
                type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: Some(DfdlValue::String("I6".into())),
            }),
            tag_props,
        )
        .unwrap();
    let body_id = sb
        .add_term_with_props(
            QName::local("body"),
            TermKind::Element(CompiledElement {
                name: QName::local("body"),
                type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: Some(DfdlValue::String("ABCDEFGHIJKLMN".into())),
            }),
            body_props,
        )
        .unwrap();
    let dec_id = sb
        .add_term_with_props(
            QName::local("amt"),
            TermKind::Element(CompiledElement {
                name: QName::local("amt"),
                type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::Decimal),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            dec_props,
        )
        .unwrap();
    let seq_id = sb
        .add_term(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![tag_id, body_id, dec_id],
            }),
        )
        .unwrap();
    let root_id = sb
        .add_term(
            QName::local("Msg"),
            TermKind::Element(CompiledElement {
                name: QName::local("Msg"),
                type_ir: dfdl_hir::ir::CompiledType::Complex(seq_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    sb.set_root(root_id);
    let schema = sb.build_semantic().unwrap();
    let mut gen = PayloadGenerator::new(&schema, 99);
    let payload = gen.generate_valid().unwrap();
    assert_eq!(&payload.bytes[..16], b"I6ABCDEFGHIJKLMN");
    assert_eq!(&payload.bytes[16..], b"42.0");
    let _ = xsd;

    // 2. Deeply nested schema graph (beyond depth cap) terminates cleanly without stack overflow,
    //    and SchemaBuilder rejects cyclic/dangling schema references by construction.
    let mut csb = SchemaBuilder::new();
    let leaf = csb
        .add_term(
            QName::local("leaf"),
            TermKind::Element(CompiledElement {
                name: QName::local("leaf"),
                type_ir: dfdl_hir::ir::CompiledType::Simple(
                    dfdl_core::infoset::DfdlSimpleType::Int,
                ),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    let mut cur_child = leaf;
    for i in 0..40 {
        let s = csb
            .add_term(
                QName::local(&format!("s{i}")),
                TermKind::Sequence(CompiledSequence {
                    members: vec![cur_child],
                }),
            )
            .unwrap();
        cur_child = csb
            .add_term(
                QName::local(&format!("n{i}")),
                TermKind::Element(CompiledElement {
                    name: QName::local(&format!("n{i}")),
                    type_ir: dfdl_hir::ir::CompiledType::Complex(s),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
    }
    csb.set_root(cur_child);
    let deep_schema = csb.build_semantic().unwrap();
    let analysis = dfdl_payload_generator::SchemaAnalysis::analyze(&deep_schema);
    let mut prng = dfdl_payload_generator::FastPrng::new(1);
    let mut builder = dfdl_payload_generator::ValidPayloadBuilder::new(
        &deep_schema,
        &analysis,
        &mut prng,
        dfdl_payload_generator::GenerationConfig::default(),
    );
    let doc: DFDLResult<_> = builder.build_infoset();
    assert!(
        doc.is_ok(),
        "deep schema infoset build must terminate cleanly"
    );
}
