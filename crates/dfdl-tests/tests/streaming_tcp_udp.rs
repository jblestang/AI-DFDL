//! End-to-end TCP/UDP streaming integration tests for pull-streaming DFDL parsing.
//!
//! Exercises [`MessageStream`] and [`LayeredRouter`] against real loopback
//! `std::net::{TcpListener, TcpStream, UdpSocket}` sockets while keeping all
//! library crates 100% `#![no_std]` + `alloc`.

#![allow(
    missing_docs,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use dfdl_core::error::DFDLErrorKind;
use dfdl_core::infoset::{DfdlValue, ElementState, InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::io::{
    BitWriter, BytePuller, BytePusher, DisconnectReason, PullResult, PushResult, SlicePuller,
    StreamingConfig, VecByteSink,
};
use dfdl_core::kernel::layer::LayerRegistry;
use dfdl_core::ParseKind;
use dfdl_parser::{LayeredRouter, MessageStream, RouteRule, StreamItem, StreamMode};
use dfdl_schema::SchemaCompiler;
use dfdl_unparser::UnparserEngine;

/// `std::net::TcpStream` adapter implementing the `#![no_std]` [`BytePuller`] and [`BytePusher`] traits.
struct TcpAdapter(TcpStream);

impl BytePuller for TcpAdapter {
    fn pull(&mut self, dst: &mut [u8]) -> PullResult {
        match self.0.read(dst) {
            Ok(0) => PullResult::Eof,
            Ok(n) => PullResult::Bytes(n),
            Err(err) => PullResult::Disconnected(map_io_error(&err)),
        }
    }
}

impl BytePusher for TcpAdapter {
    fn push(&mut self, src: &[u8]) -> PushResult {
        match self.0.write(src) {
            Ok(n) => PushResult::Written(n),
            Err(err) => PushResult::Disconnected(map_io_error(&err)),
        }
    }
}

/// Maps `std::io::ErrorKind` to transport-agnostic [`DisconnectReason`].
fn map_io_error(err: &io::Error) -> DisconnectReason {
    match err.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => DisconnectReason::Timeout,
        io::ErrorKind::ConnectionReset
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::BrokenPipe => DisconnectReason::PeerReset,
        io::ErrorKind::UnexpectedEof => DisconnectReason::GracefulEof,
        _ => DisconnectReason::TransportError(err.raw_os_error().unwrap_or(-1)),
    }
}

/// Opens a loopback TCP connection pair `(server_stream, client_stream)`.
fn tcp_pair() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("local_addr");
    let client = TcpStream::connect(addr).expect("connect");
    let (server, _) = listener.accept().expect("accept");
    client.set_nodelay(true).expect("nodelay client");
    server.set_nodelay(true).expect("nodelay server");
    (server, client)
}

/// Extracts a field value by local element name from `doc`.
fn find_val<'a>(doc: &'a InfosetDocument, name: &str) -> Option<&'a DfdlValue> {
    let root = doc.root.as_ref()?;
    let mut stack: Vec<&InfosetElement> = vec![root];
    while let Some(elem) = stack.pop() {
        if elem.name.local_name == name {
            if let ElementState::Value(v) = &elem.state {
                return Some(v);
            }
        }
        for child in elem.children.iter().rev() {
            let InfosetNode::Element(ce) = child;
            stack.push(ce);
        }
    }
    None
}

/// Encodes an [`InfosetDocument`] back to wire bytes via `UnparserEngine`.
fn unparse_doc(
    schema: &dfdl_sir::semantic::SemanticSchema,
    doc: &InfosetDocument,
    registry: Option<&LayerRegistry>,
) -> Vec<u8> {
    let sink = VecByteSink::new();
    let mut writer = BitWriter::new(
        sink,
        dfdl_core::io::BitOrder::MostSignificantBitFirst,
        dfdl_core::io::ByteOrder::BigEndian,
    );
    let mut engine = UnparserEngine::new(schema, &mut writer);
    if let Some(reg) = registry {
        engine = engine.with_layer_registry(reg);
    }
    engine.unparse_document(doc).expect("unparse_document");
    writer.flush().expect("flush");
    writer.into_sink().into_vec()
}

/// Compiles a schema with explicit `LayerRegistry` support (`#![no_std]` compatible pattern).
fn compile_with_layers(xsd: &str, registry: &LayerRegistry) -> dfdl_sir::semantic::SemanticSchema {
    SchemaCompiler::compat()
        .with_layer_registry(registry)
        .compile_str(xsd)
        .expect("compile schema with layers")
}

/// Builds a `dfdl_layers` registry populated with all standard layers.
fn layer_registry() -> LayerRegistry {
    let mut reg = LayerRegistry::new();
    dfdl_layers::register_all(&mut reg);
    reg
}

/// Length-prefixed binary frame: `tag: u8, len: u16 (BE), payload: hexBinary[len]`.
const LEN_PREFIX_XSD: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                   binaryNumberRep="binary" alignment="1" alignmentUnits="bits"
                   leadingSkip="0" trailingSkip="0" lengthUnits="bytes"
                   initiatedContent="no" separator="" terminator=""
                   ignoreCase="no" encoding="utf-8" encodingErrorPolicy="replace"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="Frame">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="tag" type="xs:unsignedByte" dfdl:lengthKind="implicit"/>
        <xs:element name="len" type="xs:unsignedShort" dfdl:lengthKind="implicit"/>
        <xs:element name="payload" type="xs:hexBinary" dfdl:lengthKind="explicit" dfdl:length="{ ../len }"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

fn build_frame(tag: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(3 + payload.len());
    out.push(tag);
    out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

#[test]
fn test_tcp_length_prefixed_trickle_coalesced_and_request_response() {
    let schema = SchemaCompiler::compat()
        .compile_str(LEN_PREFIX_XSD)
        .expect("compile LEN_PREFIX_XSD");

    // 1. Trickle 1 byte at a time + 50 coalesced frames.
    let (mut server, client) = tcp_pair();
    let expected: Vec<(u8, Vec<u8>)> = (0u8..53)
        .map(|i| (i, vec![i.wrapping_mul(3); (i % 7) as usize + 1]))
        .collect();
    let expected_tx = expected.clone();
    let sender = thread::spawn(move || {
        // First 3 messages: drip 1 byte at a time with tiny delay to force partial TCP reads.
        for (tag, payload) in &expected_tx[..3] {
            for b in build_frame(*tag, payload) {
                server.write_all(&[b]).expect("write 1 byte");
                thread::sleep(Duration::from_millis(2));
            }
        }
        // Next 50 messages: coalesce into one single TCP write.
        let mut burst = Vec::new();
        for (tag, payload) in &expected_tx[3..] {
            burst.extend_from_slice(&build_frame(*tag, payload));
        }
        server.write_all(&burst).expect("write burst");
        drop(server);
    });

    let mut stream = MessageStream::new(&schema, TcpAdapter(client));
    for (exp_tag, exp_payload) in &expected {
        match stream.next_document().expect("next_document") {
            StreamItem::Message((doc, errs)) => {
                assert!(errs.is_empty());
                assert_eq!(
                    find_val(&doc, "tag"),
                    Some(&DfdlValue::UnsignedByte(*exp_tag))
                );
                assert_eq!(
                    find_val(&doc, "payload"),
                    Some(&DfdlValue::HexBinary(exp_payload.clone()))
                );
            }
            other => panic!("expected Message, got {other:?}"),
        }
    }
    match stream.next_document().expect("eof") {
        StreamItem::Disconnected(report) => {
            assert_eq!(report.reason, DisconnectReason::GracefulEof);
            assert_eq!(report.messages_decoded, expected.len() as u64);
            assert_eq!(report.trailing_bytes, 0);
        }
        other => panic!("expected Disconnected(GracefulEof), got {other:?}"),
    }
    sender.join().expect("sender join");

    // 2. Request/Response zero-deadlock check: server waits for ACK before sending message 2.
    let (mut server2, client2) = tcp_pair();
    client2
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("read timeout");
    let (ack_tx, ack_rx) = mpsc::channel();
    let rr_sender = thread::spawn(move || {
        server2
            .write_all(&build_frame(0xA1, b"REQ1"))
            .expect("req1");
        ack_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("must not deadlock");
        server2
            .write_all(&build_frame(0xB2, b"REQ2"))
            .expect("req2");
    });
    let mut rr_stream = MessageStream::new(&schema, TcpAdapter(client2));
    let StreamItem::Message((d1, _)) = rr_stream.next_document().expect("msg1") else {
        panic!("expected msg1");
    };
    assert_eq!(
        find_val(&d1, "payload"),
        Some(&DfdlValue::HexBinary(b"REQ1".to_vec()))
    );
    ack_tx.send(()).expect("ack");
    let StreamItem::Message((d2, _)) = rr_stream.next_document().expect("msg2") else {
        panic!("expected msg2");
    };
    assert_eq!(
        find_val(&d2, "payload"),
        Some(&DfdlValue::HexBinary(b"REQ2".to_vec()))
    );
    rr_sender.join().expect("rr_sender join");
}

#[test]
fn test_tcp_fixed_binary_fast_path_split_mid_frame() {
    let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                   binaryNumberRep="binary" alignment="1" alignmentUnits="bits"
                   leadingSkip="0" trailingSkip="0" lengthKind="implicit" lengthUnits="bytes"
                   initiatedContent="no" separator="" terminator="" ignoreCase="no"
                   encoding="utf-8" encodingErrorPolicy="replace"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="Fixed">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="a" type="xs:unsignedShort"/>
        <xs:element name="b" type="xs:unsignedInt"/>
        <xs:element name="c" type="xs:unsignedShort"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
    let schema = SchemaCompiler::compat()
        .compile_str(xsd)
        .expect("compile fixed");
    let (mut server, client) = tcp_pair();
    let mut wire = Vec::new();
    wire.extend_from_slice(&0x1234u16.to_be_bytes());
    wire.extend_from_slice(&0xDEADBEEFu32.to_be_bytes());
    wire.extend_from_slice(&0xCAFEu16.to_be_bytes());

    let sender = thread::spawn(move || {
        server.write_all(&wire[..3]).expect("part1");
        thread::sleep(Duration::from_millis(5));
        server.write_all(&wire[3..]).expect("part2");
    });

    let mut stream = MessageStream::new(&schema, TcpAdapter(client));
    let StreamItem::Message((doc, _)) = stream.next_document().expect("fixed msg") else {
        panic!("expected fixed message");
    };
    assert_eq!(find_val(&doc, "a"), Some(&DfdlValue::UnsignedShort(0x1234)));
    assert_eq!(
        find_val(&doc, "b"),
        Some(&DfdlValue::UnsignedInt(0xDEADBEEF))
    );
    assert_eq!(find_val(&doc, "c"), Some(&DfdlValue::UnsignedShort(0xCAFE)));
    sender.join().expect("join");
}

#[test]
fn test_tcp_delimited_crlf_split_across_segments() {
    let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="text" encoding="ascii" encodingErrorPolicy="error"
                   alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                   byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                   lengthKind="delimited" lengthUnits="bytes" initiatedContent="no"
                   separator="" terminator="" ignoreCase="no"
                   textTrimKind="none" textPadKind="none"
                   textStringJustification="left" escapeSchemeRef=""
                   documentFinalTerminatorCanBeMissing="no"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="Line" type="xs:string" dfdl:terminator="%CR;%LF;"/>
</xs:schema>"#;
    let schema = SchemaCompiler::compat()
        .compile_str(xsd)
        .expect("compile line");
    let (mut server, client) = tcp_pair();
    let sender = thread::spawn(move || {
        // Deliberately split CRLF across two TCP segments.
        server.write_all(b"HELLO\r").expect("seg1");
        thread::sleep(Duration::from_millis(5));
        server.write_all(b"\nWOR").expect("seg2");
        thread::sleep(Duration::from_millis(5));
        server.write_all(b"LD\r\n").expect("seg3");
    });

    let mut stream = MessageStream::new(&schema, TcpAdapter(client));
    let StreamItem::Message((d1, _)) = stream.next_document().expect("line1") else {
        panic!("expected line1");
    };
    let StreamItem::Message((d2, _)) = stream.next_document().expect("line2") else {
        panic!("expected line2");
    };
    assert_eq!(
        find_val(&d1, "Line"),
        Some(&DfdlValue::String("HELLO".into()))
    );
    assert_eq!(
        find_val(&d2, "Line"),
        Some(&DfdlValue::String("WORLD".into()))
    );
    sender.join().expect("join");
}

#[test]
fn test_tcp_backtracking_pou_choice_across_split() {
    let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                   binaryNumberRep="binary" alignment="1" alignmentUnits="bits"
                   leadingSkip="0" trailingSkip="0" lengthKind="implicit" lengthUnits="bytes"
                   initiatedContent="no" separator="" terminator="" ignoreCase="no"
                   encoding="utf-8" encodingErrorPolicy="replace"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="Msg">
    <xs:complexType>
      <xs:choice>
        <xs:element name="wide">
          <xs:complexType>
            <xs:sequence>
              <xs:element name="w1" type="xs:unsignedInt">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                  <dfdl:assert>{ . eq 4294967295 }</dfdl:assert>
                </xs:appinfo></xs:annotation>
              </xs:element>
              <xs:element name="w2" type="xs:unsignedInt"/>
            </xs:sequence>
          </xs:complexType>
        </xs:element>
        <xs:element name="narrow" type="xs:unsignedInt"/>
      </xs:choice>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
    let schema = SchemaCompiler::compat()
        .compile_str(xsd)
        .expect("compile choice");
    let (mut server, client) = tcp_pair();
    let mut wire = Vec::new();
    wire.extend_from_slice(&0x00000011u32.to_be_bytes());
    wire.extend_from_slice(&0x00000022u32.to_be_bytes());

    let sender = thread::spawn(move || {
        // Split inside the first 4 bytes so branch 1 pulls across segments before backtracking.
        server.write_all(&wire[..2]).expect("p1");
        thread::sleep(Duration::from_millis(5));
        server.write_all(&wire[2..]).expect("p2");
    });

    let mut stream = MessageStream::new(&schema, TcpAdapter(client));
    let StreamItem::Message((d1, _)) = stream.next_document().expect("m1") else {
        panic!("expected m1");
    };
    let StreamItem::Message((d2, _)) = stream.next_document().expect("m2") else {
        panic!("expected m2");
    };
    assert_eq!(find_val(&d1, "narrow"), Some(&DfdlValue::UnsignedInt(0x11)));
    assert_eq!(find_val(&d2, "narrow"), Some(&DfdlValue::UnsignedInt(0x22)));
    sender.join().expect("join");
}

#[test]
fn test_tcp_truncation_and_timeout_disconnects() {
    let schema = SchemaCompiler::compat()
        .compile_str(LEN_PREFIX_XSD)
        .expect("compile");

    // 1. Mid-message graceful FIN -> TruncatedDisconnect.
    let (mut server, client) = tcp_pair();
    let sender = thread::spawn(move || {
        server
            .write_all(&[0x01, 0x00, 0x08, 0xAA, 0xBB])
            .expect("partial");
        drop(server);
    });
    let mut stream = MessageStream::new(&schema, TcpAdapter(client));
    match stream.next_document().expect("truncated") {
        StreamItem::TruncatedDisconnect { report, .. } => {
            assert_eq!(report.reason, DisconnectReason::GracefulEof);
            assert_eq!(report.messages_decoded, 0);
            assert_eq!(report.trailing_bytes, 5);
        }
        other => panic!("expected TruncatedDisconnect, got {other:?}"),
    }
    sender.join().expect("join");

    // 1b. Header-only truncation (3-byte header with len=8 and 0 payload bytes before FIN).
    let (mut server_h, client_h) = tcp_pair();
    let sender_h = thread::spawn(move || {
        server_h
            .write_all(&[0x02, 0x00, 0x08])
            .expect("header only");
        drop(server_h);
    });
    let mut stream_h = MessageStream::new(&schema, TcpAdapter(client_h));
    match stream_h.next_document().expect("header truncated") {
        StreamItem::TruncatedDisconnect { report, .. } => {
            assert_eq!(report.reason, DisconnectReason::GracefulEof);
            assert_eq!(report.messages_decoded, 0);
            assert_eq!(report.trailing_bytes, 3);
        }
        other => panic!("expected TruncatedDisconnect(3), got {other:?}"),
    }
    sender_h.join().expect("join_h");

    // 2. Read timeout mid-stream -> DisconnectReason::Timeout.
    let (_hold_server, client_t) = tcp_pair();
    client_t
        .set_read_timeout(Some(Duration::from_millis(50)))
        .expect("timeout");
    let mut t_stream = MessageStream::new(&schema, TcpAdapter(client_t));
    match t_stream.next_document().expect("timeout result") {
        StreamItem::Disconnected(report) => {
            assert_eq!(report.reason, DisconnectReason::Timeout);
        }
        other => panic!("expected Disconnected(Timeout), got {other:?}"),
    }
}

#[test]
fn test_tcp_5000_messages_constant_memory_rebase() {
    let schema = SchemaCompiler::compat()
        .compile_str(LEN_PREFIX_XSD)
        .expect("compile");
    let (mut server, client) = tcp_pair();
    const COUNT: usize = 5_000;
    let payload = [0x5Au8; 16];
    let frame = build_frame(0x77, &payload);
    let expected_total = (frame.len() * COUNT) as u64;

    let sender = thread::spawn(move || {
        for _ in 0..COUNT {
            server.write_all(&frame).expect("write frame");
        }
    });

    let mut stream = MessageStream::new(&schema, TcpAdapter(client));
    let mut max_buf = 0usize;
    let mut seen = 0usize;
    loop {
        match stream.next_document().expect("msg") {
            StreamItem::Message((doc, _)) => {
                assert_eq!(find_val(&doc, "tag"), Some(&DfdlValue::UnsignedByte(0x77)));
                max_buf = max_buf.max(stream.buffered_bytes());
                seen += 1;
            }
            StreamItem::Disconnected(report) => {
                assert_eq!(report.reason, DisconnectReason::GracefulEof);
                assert_eq!(report.total_bytes_consumed, expected_total);
                break;
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(seen, COUNT);
    assert!(max_buf <= 8192, "sliding buffer grew unbounded: {max_buf}");
    sender.join().expect("join");
}

#[test]
fn test_max_buffer_bytes_anti_dos_limit() {
    let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="text" encoding="ascii" encodingErrorPolicy="error"
                   alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                   byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                   lengthKind="delimited" lengthUnits="bytes" initiatedContent="no"
                   separator="" terminator="" ignoreCase="no"
                   textTrimKind="none" textPadKind="none"
                   textStringJustification="left" escapeSchemeRef=""
                   documentFinalTerminatorCanBeMissing="no"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="Line" type="xs:string" dfdl:terminator="%LF;"/>
</xs:schema>"#;
    let schema = SchemaCompiler::compat().compile_str(xsd).expect("compile");
    let endless = vec![b'A'; 1024];
    let mut stream = MessageStream::with_config(
        &schema,
        SlicePuller::with_chunk_size(&endless, 16),
        StreamMode::Stream,
        StreamingConfig {
            max_buffer_bytes: 64,
            read_chunk_size: 16,
        },
    );
    let err = stream.next_document().unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::ImplementationLimit);
}

#[test]
fn test_udp_datagram_mode_and_trailing_garbage_rejected() {
    let schema = SchemaCompiler::compat()
        .compile_str(LEN_PREFIX_XSD)
        .expect("compile");
    let rx = UdpSocket::bind("127.0.0.1:0").expect("bind rx");
    let tx = UdpSocket::bind("127.0.0.1:0").expect("bind tx");
    let rx_addr = rx.local_addr().expect("rx addr");

    // 1. Valid datagram.
    let dgram = build_frame(0x33, b"UDP-OK");
    tx.send_to(&dgram, rx_addr).expect("send valid");
    let mut buf = [0u8; 256];
    let (n, _) = rx.recv_from(&mut buf).expect("recv valid");
    let mut s = MessageStream::new_datagram(&schema, SlicePuller::new(&buf[..n]));
    match s.next_document().expect("udp msg") {
        StreamItem::Message((doc, errs)) => {
            assert!(errs.is_empty());
            assert_eq!(find_val(&doc, "tag"), Some(&DfdlValue::UnsignedByte(0x33)));
            assert_eq!(
                find_val(&doc, "payload"),
                Some(&DfdlValue::HexBinary(b"UDP-OK".to_vec()))
            );
        }
        other => panic!("expected udp message, got {other:?}"),
    }
    assert!(matches!(
        s.next_document().expect("second poll"),
        StreamItem::Disconnected(_)
    ));

    // 2. Datagram with trailing garbage must fail with LeftoverData.
    let mut bad = build_frame(0x34, b"HI");
    bad.push(0xFF);
    tx.send_to(&bad, rx_addr).expect("send bad");
    let (n2, _) = rx.recv_from(&mut buf).expect("recv bad");
    let mut s2 = MessageStream::new_datagram(&schema, SlicePuller::new(&buf[..n2]));
    let err = s2.next_document().unwrap_err();
    assert_eq!(
        err.class(),
        dfdl_core::error::ErrorClass::Parse(ParseKind::LeftoverData)
    );
}

#[test]
fn test_tcp_and_udp_dfdl_layers_fixed_boundary_gzip_base64() {
    let reg = layer_registry();

    // 1. fixedLength layer split across TCP segments.
    let fixed_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                   binaryNumberRep="binary" alignment="1" alignmentUnits="bytes"
                   leadingSkip="0" trailingSkip="0" lengthKind="implicit" lengthUnits="bytes"
                   initiatedContent="no" separator="" terminator="" ignoreCase="no"
                   encoding="ascii" encodingErrorPolicy="error"/>
      <dfdl:defineVariable name="fixedLength" type="xs:int" defaultValue="6"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="Msg">
    <xs:complexType>
      <xs:sequence dfdlx:layer="fixedLength">
        <xs:element name="a" type="xs:unsignedShort"/>
        <xs:element name="b" type="xs:unsignedInt"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
    let fixed_schema = compile_with_layers(fixed_xsd, &reg);
    let (mut srv, cli) = tcp_pair();
    let mut wire = Vec::new();
    wire.extend_from_slice(&0x0102u16.to_be_bytes());
    wire.extend_from_slice(&0x03040506u32.to_be_bytes());
    let sender = thread::spawn(move || {
        srv.write_all(&wire[..2]).expect("p1");
        thread::sleep(Duration::from_millis(5));
        srv.write_all(&wire[2..]).expect("p2");
    });
    let mut s = MessageStream::new(&fixed_schema, TcpAdapter(cli)).with_layer_registry(&reg);
    let StreamItem::Message((doc, _)) = s.next_document().expect("fixedLayer") else {
        panic!("expected fixedLayer message");
    };
    assert_eq!(find_val(&doc, "a"), Some(&DfdlValue::UnsignedShort(0x0102)));
    assert_eq!(
        find_val(&doc, "b"),
        Some(&DfdlValue::UnsignedInt(0x03040506))
    );
    sender.join().expect("join");

    // 2. boundaryMark layer with marker split across TCP segments and coalesced with PDU 2.
    let bm_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="text" encoding="ascii" encodingErrorPolicy="error"
                   alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                   byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                   lengthKind="delimited" lengthUnits="bytes" initiatedContent="no"
                   separator="" terminator="" ignoreCase="no"
                   textTrimKind="none" textPadKind="none"
                   textStringJustification="left" escapeSchemeRef=""
                   documentFinalTerminatorCanBeMissing="yes"/>
      <dfdl:defineVariable name="boundaryMark" type="xs:string" defaultValue="END"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="Msg">
    <xs:complexType>
      <xs:sequence dfdlx:layer="boundaryMark">
        <xs:element name="body" type="xs:string"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
    let bm_schema = compile_with_layers(bm_xsd, &reg);
    let (mut srv2, cli2) = tcp_pair();
    let sender2 = thread::spawn(move || {
        srv2.write_all(b"FIRST_E").expect("bm1");
        thread::sleep(Duration::from_millis(5));
        srv2.write_all(b"NDSECOND_END").expect("bm2");
    });
    let mut s2 = MessageStream::new(&bm_schema, TcpAdapter(cli2)).with_layer_registry(&reg);
    let StreamItem::Message((d1, _)) = s2.next_document().expect("bm d1") else {
        panic!("expected bm d1");
    };
    let d2_item = s2.next_document().expect("bm d2");
    let StreamItem::Message((d2, _)) = d2_item else {
        panic!("expected bm d2, got {d2_item:?}");
    };
    assert_eq!(
        find_val(&d1, "body"),
        Some(&DfdlValue::String("FIRST_".into()))
    );
    assert_eq!(
        find_val(&d2, "body"),
        Some(&DfdlValue::String("SECOND_".into()))
    );
    sender2.join().expect("join2");

    // 3. gzip layer split mid-DEFLATE and mid-trailer across TCP.
    let gzip_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="text" encoding="ascii" encodingErrorPolicy="error"
                   alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                   byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                   lengthKind="delimited" lengthUnits="bytes" initiatedContent="no"
                   separator="" terminator="" ignoreCase="no"
                   textTrimKind="none" textPadKind="none"
                   textStringJustification="left" escapeSchemeRef=""
                   documentFinalTerminatorCanBeMissing="yes"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="Msg">
    <xs:complexType>
      <xs:sequence dfdlx:layer="gzip">
        <xs:element name="text" type="xs:string"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
    let gzip_schema = compile_with_layers(gzip_xsd, &reg);
    let gz_bytes = dfdl_layers::gzip::gzip_compress(b"hello streaming gzip!", 6);
    let mid = gz_bytes.len() / 2;
    let trailer_split = gz_bytes.len() - 3;
    let (mut srv3, cli3) = tcp_pair();
    let gz_tx = gz_bytes.clone();
    let sender3 = thread::spawn(move || {
        srv3.write_all(&gz_tx[..mid]).expect("gz1");
        thread::sleep(Duration::from_millis(5));
        srv3.write_all(&gz_tx[mid..trailer_split]).expect("gz2");
        thread::sleep(Duration::from_millis(5));
        srv3.write_all(&gz_tx[trailer_split..]).expect("gz3");
    });
    let mut s3 = MessageStream::new(&gzip_schema, TcpAdapter(cli3)).with_layer_registry(&reg);
    let StreamItem::Message((gd, _)) = s3.next_document().expect("gz msg") else {
        panic!("expected gz msg");
    };
    assert_eq!(
        find_val(&gd, "text"),
        Some(&DfdlValue::String("hello streaming gzip!".into()))
    );
    sender3.join().expect("join3");

    // 4. base64_MIME layer inside explicit-length parent (same API on UDP datagram).
    let b64_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                   binaryNumberRep="binary" alignment="1" alignmentUnits="bytes"
                   leadingSkip="0" trailingSkip="0" lengthKind="implicit" lengthUnits="bytes"
                   initiatedContent="no" separator="" terminator="" ignoreCase="no"
                   encoding="ascii" encodingErrorPolicy="error"
                   textTrimKind="none" textPadKind="none"
                   textStringJustification="left" escapeSchemeRef=""/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="Msg">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="len" type="xs:unsignedShort"/>
        <xs:element name="b64" dfdl:lengthKind="explicit" dfdl:length="{ ../len }">
          <xs:complexType>
            <xs:sequence dfdlx:layer="base64_MIME">
              <xs:element name="val" type="xs:unsignedInt"/>
            </xs:sequence>
          </xs:complexType>
        </xs:element>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
    let b64_schema = compile_with_layers(b64_xsd, &reg);
    let b64_payload = dfdl_layers::base64::try_encode_base64_mime(&0x11223344u32.to_be_bytes())
        .expect("encode b64");
    let mut b64_wire = Vec::new();
    b64_wire.extend_from_slice(&(b64_payload.len() as u16).to_be_bytes());
    b64_wire.extend_from_slice(&b64_payload);

    let mut s4 = MessageStream::new_datagram(&b64_schema, SlicePuller::new(&b64_wire))
        .with_layer_registry(&reg);
    let StreamItem::Message((bd, _)) = s4.next_document().expect("b64 msg") else {
        panic!("expected b64 msg");
    };
    assert_eq!(
        find_val(&bd, "val"),
        Some(&DfdlValue::UnsignedInt(0x11223344))
    );
}

#[test]
fn test_multilayer_router_l0_l1_l2_roundtrip_tcp_and_udp() {
    let l0_schema = SchemaCompiler::compat()
        .compile_str(LEN_PREFIX_XSD)
        .expect("compile L0");

    let l1_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                   binaryNumberRep="binary" alignment="1" alignmentUnits="bits"
                   leadingSkip="0" trailingSkip="0" lengthUnits="bytes"
                   initiatedContent="no" separator="" terminator=""
                   ignoreCase="no" encoding="utf-8" encodingErrorPolicy="replace"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="Mid">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="kind" type="xs:unsignedByte" dfdl:lengthKind="implicit"/>
        <xs:element name="inner_len" type="xs:unsignedByte" dfdl:lengthKind="implicit"/>
        <xs:element name="inner" type="xs:hexBinary" dfdl:lengthKind="explicit" dfdl:length="{ ../inner_len }"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
    let l1_schema = SchemaCompiler::compat()
        .compile_str(l1_xsd)
        .expect("compile L1");

    let l2_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                   binaryNumberRep="binary" alignment="1" alignmentUnits="bits"
                   leadingSkip="0" trailingSkip="0" lengthKind="implicit" lengthUnits="bytes"
                   initiatedContent="no" separator="" terminator=""
                   ignoreCase="no" encoding="utf-8" encodingErrorPolicy="replace"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="Leaf">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="seq" type="xs:unsignedShort"/>
        <xs:element name="val" type="xs:unsignedInt"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
    let l2_schema = SchemaCompiler::compat()
        .compile_str(l2_xsd)
        .expect("compile L2");

    // Build L0 -> L1 -> L2 wire bytes.
    let mut l2_bytes = Vec::new();
    l2_bytes.extend_from_slice(&7u16.to_be_bytes());
    l2_bytes.extend_from_slice(&0xCAFEBABEu32.to_be_bytes());
    let mut l1_bytes = Vec::new();
    l1_bytes.push(9u8);
    l1_bytes.push(l2_bytes.len() as u8);
    l1_bytes.extend_from_slice(&l2_bytes);
    let l0_wire = build_frame(1, &l1_bytes);

    let mut l1_routes = BTreeMap::new();
    l1_routes.insert("9".into(), RouteRule::leaf("L2", &l2_schema));
    let mut l0_routes = BTreeMap::new();
    l0_routes.insert(
        "1".into(),
        RouteRule::leaf("L1", &l1_schema).then_routed("kind", "inner", l1_routes),
    );
    let router = LayeredRouter::routed("L0", "tag", "payload", l0_routes);

    // TCP path.
    let (mut srv, cli) = tcp_pair();
    let tx_wire = l0_wire.clone();
    let sender = thread::spawn(move || {
        for chunk in tx_wire.chunks(3) {
            srv.write_all(chunk).expect("chunk");
            thread::sleep(Duration::from_millis(2));
        }
    });
    let mut tcp_stream = MessageStream::new(&l0_schema, TcpAdapter(cli));
    let StreamItem::Message((doc, errs)) = tcp_stream.next_document().expect("l0 tcp") else {
        panic!("expected l0 tcp");
    };
    let stack = router.decode_nested(doc, errs).expect("decode_nested tcp");
    assert_eq!(stack.layers.len(), 3);
    assert_eq!(
        find_val(&stack.layers[2].document, "seq"),
        Some(&DfdlValue::UnsignedShort(7))
    );
    assert_eq!(
        find_val(&stack.layers[2].document, "val"),
        Some(&DfdlValue::UnsignedInt(0xCAFEBABE))
    );
    // Verify round-trip unparse on L0 matches exact wire bytes.
    assert_eq!(
        unparse_doc(&l0_schema, &stack.layers[0].document, None),
        l0_wire
    );
    sender.join().expect("join");

    // UDP path with identical API.
    let mut udp_stream = MessageStream::new_datagram(&l0_schema, SlicePuller::new(&l0_wire));
    let StreamItem::Message((udoc, uerrs)) = udp_stream.next_document().expect("l0 udp") else {
        panic!("expected l0 udp");
    };
    let ustack = router
        .decode_nested(udoc, uerrs)
        .expect("decode_nested udp");
    assert_eq!(ustack.layers.len(), 3);
    assert_eq!(
        find_val(&ustack.layers[2].document, "val"),
        Some(&DfdlValue::UnsignedInt(0xCAFEBABE))
    );
}

#[test]
fn test_tcp_message_sink_to_message_stream_roundtrip() {
    let schema = SchemaCompiler::compat()
        .compile_str(LEN_PREFIX_XSD)
        .expect("compile LEN_PREFIX_XSD");
    let src_wire = build_frame(0x42, b"TX-TO-RX");
    let mut parser_stream = MessageStream::new_datagram(&schema, SlicePuller::new(&src_wire));
    let StreamItem::Message((doc, _)) = parser_stream.next_document().expect("parse template")
    else {
        panic!("expected template message");
    };

    let (srv, cli) = tcp_pair();
    let schema_tx = schema.clone();
    let tx_thread = thread::spawn(move || {
        let mut tx = dfdl_unparser::MessageSink::new(&schema_tx, TcpAdapter(srv));
        for _ in 0..3 {
            match tx.send_document(&doc).expect("send_document") {
                dfdl_unparser::SendOutcome::Sent { bytes, .. } => assert_eq!(bytes, src_wire.len()),
                other => panic!("expected Sent, got {other:?}"),
            }
        }
        assert_eq!(tx.messages_sent(), 3);
        assert_eq!(tx.total_bytes_sent(), (src_wire.len() * 3) as u64);
    });

    let mut rx = MessageStream::new(&schema, TcpAdapter(cli));
    for _ in 0..3 {
        let StreamItem::Message((rx_doc, errs)) = rx.next_document().expect("rx doc") else {
            panic!("expected rx doc");
        };
        assert!(errs.is_empty());
        assert_eq!(
            find_val(&rx_doc, "tag"),
            Some(&DfdlValue::UnsignedByte(0x42))
        );
        assert_eq!(
            find_val(&rx_doc, "payload"),
            Some(&DfdlValue::HexBinary(b"TX-TO-RX".to_vec()))
        );
    }
    assert!(matches!(
        rx.next_document().expect("rx eof"),
        StreamItem::Disconnected(report)
            if report.reason == DisconnectReason::GracefulEof
                && report.messages_decoded == 3
                && report.trailing_bytes == 0
    ));
    tx_thread.join().expect("tx join");
}
