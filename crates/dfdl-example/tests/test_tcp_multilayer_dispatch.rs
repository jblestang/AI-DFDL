//! Integration tests for the 2-layer TCP `<xs:import>` + `dfdl:choiceDispatchKey`
//! example (`MANAGEMENT` = 0, `FAKETDL` = 1).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use dfdl_core::error::ErrorClass;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::infoset::{DfdlValue, ElementState};
use dfdl_core::io::{BytePuller, DisconnectReason, PullResult, SlicePuller};
use dfdl_core::ParseKind;
use dfdl_parser::{MessageStream, StreamItem};
use dfdl_schema::SchemaCompiler;

const ENVELOPE_XSD: &str = include_str!("../schemas/tcp_multilayer_envelope.dfdl.xsd");
const MANAGEMENT_XSD: &str = include_str!("../schemas/tcp_management.dfdl.xsd");

struct TcpPuller(TcpStream);

impl BytePuller for TcpPuller {
    fn pull(&mut self, dst: &mut [u8]) -> PullResult {
        match self.0.read(dst) {
            Ok(0) => PullResult::Eof,
            Ok(n) => PullResult::Bytes(n),
            Err(err) => PullResult::Disconnected(match err.kind() {
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => DisconnectReason::Timeout,
                io::ErrorKind::ConnectionReset
                | io::ErrorKind::ConnectionAborted
                | io::ErrorKind::BrokenPipe => DisconnectReason::PeerReset,
                _ => DisconnectReason::TransportError(err.raw_os_error().unwrap_or(-1)),
            }),
        }
    }
}

fn compile_envelope() -> dfdl_sir::SemanticSchema {
    SchemaCompiler::new()
        .compile_str_with_resolver_and_root(
            ENVELOPE_XSD,
            |loc: &str| {
                if loc.ends_with("tcp_management.dfdl.xsd") {
                    Some(MANAGEMENT_XSD.to_string())
                } else {
                    dfdl_benchmark::resolve_faketdl_schema(loc)
                }
            },
            Some("TcpFrame"),
        )
        .expect("compile tcp_multilayer_envelope.dfdl.xsd")
}

fn build_mgmt_payload(cmd: u8, node_id: u16, ts_ms: u32, detail: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + detail.len());
    out.push(cmd);
    out.extend_from_slice(&node_id.to_be_bytes());
    out.extend_from_slice(&ts_ms.to_be_bytes());
    out.push(detail.len() as u8);
    out.extend_from_slice(detail.as_bytes());
    out
}

fn build_frame(proto_id: u8, seq: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(9 + payload.len());
    out.extend_from_slice(&0xDF01u16.to_be_bytes());
    out.push(proto_id);
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

fn find_val<'a>(doc: &'a InfosetDocument, local_name: &str) -> Option<&'a DfdlValue> {
    let root = doc.root.as_ref()?;
    let mut stack: Vec<&InfosetElement> = vec![root];
    while let Some(elem) = stack.pop() {
        if elem.name.local_name == local_name {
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

fn has_element(doc: &InfosetDocument, local_name: &str) -> bool {
    let Some(root) = doc.root.as_ref() else {
        return false;
    };
    let mut stack: Vec<&InfosetElement> = vec![root];
    while let Some(elem) = stack.pop() {
        if elem.name.local_name == local_name {
            return true;
        }
        for child in elem.children.iter().rev() {
            let InfosetNode::Element(ce) = child;
            stack.push(ce);
        }
    }
    false
}

#[test]
fn test_tcp_multilayer_dispatch_management_and_faketdl() {
    let schema = compile_envelope();

    let f1 = build_frame(0, 1, &build_mgmt_payload(0, 101, 1_000, "HEARTBEAT"));
    let f2 = build_frame(1, 2, dfdl_benchmark::data::TEST_MSG_01_DAT);
    let f3 = build_frame(0, 3, &build_mgmt_payload(2, 202, 2_500, "LINK_UP"));
    let mut burst = Vec::new();
    for (idx, chunk) in dfdl_benchmark::data::TEST_FILE_01_DAT
        .as_chunks::<64>()
        .0
        .iter()
        .enumerate()
    {
        burst.extend_from_slice(&build_frame(1, 4 + idx as u32, chunk));
    }

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    let sender = thread::spawn(move || {
        let (mut srv, _) = listener.accept().expect("accept");
        srv.set_nodelay(true).expect("nodelay");
        // Drip frame 1 byte-by-byte.
        for b in f1 {
            srv.write_all(&[b]).expect("write byte");
            thread::sleep(Duration::from_millis(1));
        }
        // Split frame 2 mid-payload.
        let mid = f2.len() / 2;
        srv.write_all(&f2[..mid]).expect("f2 p1");
        thread::sleep(Duration::from_millis(2));
        srv.write_all(&f2[mid..]).expect("f2 p2");
        // Split frame 3 mid-header.
        srv.write_all(&f3[..4]).expect("f3 p1");
        thread::sleep(Duration::from_millis(2));
        srv.write_all(&f3[4..]).expect("f3 p2");
        // Coalesce frames 4..=6.
        srv.write_all(&burst).expect("burst");
    });

    let cli = TcpStream::connect(addr).expect("connect");
    cli.set_nodelay(true).expect("nodelay cli");
    let mut stream = MessageStream::new(&schema, TcpPuller(cli));

    let mut docs = Vec::new();
    loop {
        match stream.next_document().expect("next_document") {
            StreamItem::Message((doc, errs)) => {
                assert!(errs.is_empty());
                docs.push(doc);
            }
            StreamItem::Disconnected(report) => {
                assert_eq!(report.reason, DisconnectReason::GracefulEof);
                assert_eq!(report.messages_decoded, 6);
                assert_eq!(report.trailing_bytes, 0);
                break;
            }
            other => panic!("unexpected stream item: {other:?}"),
        }
    }
    sender.join().expect("sender join");
    assert_eq!(docs.len(), 6);

    // Frame 1: MANAGEMENT Heartbeat (key = 0).
    assert_eq!(
        find_val(&docs[0], "protocolId"),
        Some(&DfdlValue::UnsignedByte(0))
    );
    assert!(has_element(&docs[0], "management"));
    assert_eq!(
        find_val(&docs[0], "command"),
        Some(&DfdlValue::UnsignedByte(0))
    );
    assert_eq!(
        find_val(&docs[0], "nodeId"),
        Some(&DfdlValue::UnsignedShort(101))
    );
    assert_eq!(
        find_val(&docs[0], "timestampMs"),
        Some(&DfdlValue::UnsignedInt(1_000))
    );
    assert_eq!(
        find_val(&docs[0], "detail"),
        Some(&DfdlValue::String("HEARTBEAT".into()))
    );

    // Frame 2: FAKETDL Air Track (key = 1).
    assert_eq!(
        find_val(&docs[1], "protocolId"),
        Some(&DfdlValue::UnsignedByte(1))
    );
    assert!(has_element(&docs[1], "faketdl"));
    assert!(has_element(&docs[1], "track"));

    // Frame 3: MANAGEMENT Status (key = 0).
    assert_eq!(
        find_val(&docs[2], "command"),
        Some(&DfdlValue::UnsignedByte(2))
    );
    assert_eq!(
        find_val(&docs[2], "nodeId"),
        Some(&DfdlValue::UnsignedShort(202))
    );
    assert_eq!(
        find_val(&docs[2], "detail"),
        Some(&DfdlValue::String("LINK_UP".into()))
    );

    // Frames 4..=6: FAKETDL Track, Identity, Ack (key = 1).
    assert!(has_element(&docs[3], "track"));
    assert!(has_element(&docs[4], "identity"));
    assert!(has_element(&docs[5], "ack"));
}

#[test]
fn test_unknown_protocol_id_fails_choice_dispatch() {
    let schema = compile_envelope();
    let bad = build_frame(9, 1, &build_mgmt_payload(0, 1, 0, "BAD"));
    let mut stream = MessageStream::new_datagram(&schema, SlicePuller::new(&bad));
    let err = stream.next_document().unwrap_err();
    assert_eq!(err.class(), ErrorClass::Parse(ParseKind::ChoiceExhausted));
    let msg = err.message.as_str();
    assert!(
        msg.contains("Choice dispatch key (9) failed to match any of the branch keys"),
        "unexpected choice dispatch error message: {msg}"
    );
}

#[test]
fn test_invalid_magic_rejected_by_assert() {
    let schema = compile_envelope();
    let mut bad = build_frame(0, 1, &build_mgmt_payload(0, 1, 0, "OK"));
    // Corrupt the 16-bit magic header from 0xDF01 to 0xBAD0.
    bad[0] = 0xBA;
    bad[1] = 0xD0;
    let mut stream = MessageStream::new_datagram(&schema, SlicePuller::new(&bad));
    let err = stream.next_document().unwrap_err();
    assert_eq!(err.class(), ErrorClass::Parse(ParseKind::AssertionFailed));
    let msg = err.message.as_str();
    assert!(
        msg.contains("Assertion failed for 'magic'"),
        "missing field name in error message: {msg}"
    );
    assert!(
        msg.contains("Invalid TcpFrame magic header (expected 0xDF01)"),
        "missing custom assert message in error message: {msg}"
    );
}
