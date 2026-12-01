//! Real-world DFDLSchemas repository conformance tests (MIL-STD-2045, PCAP, PNG, GIF, etc.).

use dfdl_core::error::DFDLErrorKind;
use dfdl_core::infoset::events::{InfosetEvent, InfosetEventSink, InfosetSource};
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetBuilder, InfosetTreeSource};
use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
use dfdl_core::io::bitstream::{BitReader, BitWriter};
use dfdl_core::io::sink::{FixedSliceByteSink, VecByteSink};
use dfdl_core::io::source::{BoundedSource, SliceByteSource};
use dfdl_core::io::traits::{BitOrder, ByteOrder, ByteSink, ByteSource, Checkpoint};
use dfdl_core::limits::ResourceLimits;
use dfdl_core::schema::builder::SchemaBuilder;
use dfdl_core::schema::ir::{
    CompiledElement, CompiledSequence, CompiledType, NodeId, TermKind,
};
use dfdl_core::spec::{ConformanceLevel, FeatureProfile, DFDL_1_0_BASELINE};
use dfdl_core::types::{BitOffset, ByteOffset, InfosetPath, QName, SourceLocation};
use dfdl_core::util::{
    checked_add_usize, checked_div_usize, checked_mul_usize, get_checked, get_slice_checked,
};
use dfdl_xml::limits::XmlReaderLimits;
use dfdl_xml::{XmlEvent, XmlReader};

    fn run_external_suite(name: &str, rel_path: &str) {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        let root_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dfdl_schemas");
        let path = root_dir.join(rel_path);
        assert!(path.exists(), "[DFDLSchemas] Suite {} not found at {:?}", name, path);
        let content = fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("[DFDLSchemas] Suite {} read error: {:?}", name, e));
        let suite = TdmlTestSuite::parse_xml(&content)
            .unwrap_or_else(|e| panic!("[DFDLSchemas] Suite {} parse XML error: {:?}", name, e));

        let report = TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        eprintln!(
            "[DFDLSchemas] Suite {}: total={}, passed={}, xfailed={}, failed={}",
            name,
            report.total,
            report.passed,
            report.xfailed,
            report.failed
        );
        for f in &report.failure_messages {
            eprintln!("  [FAIL] {}", f);
        }
        assert!(report.total > 0, "Suite {} executed 0 test cases", name);
        assert_eq!(
            report.failed, 0,
            "Suite {} had {} failures out of {} tests",
            name, report.failed, report.total
        );
        assert_eq!(
            report.passed.saturating_add(report.xfailed),
            report.total,
            "Suite {} accounting mismatch: passed ({}) + xfailed ({}) != total ({})",
            name,
            report.passed,
            report.xfailed,
            report.total
        );
    }

    #[test]
    fn test_dfdlschema_mil_std_2045() {
        run_external_suite("mil-std-2045", "mil-std-2045/src/test/resources/com/owlcyberdefense/mil-std-2045/milstd2045.tdml");
    }

    #[test]
    fn test_dfdlschema_ntp() {
        run_external_suite("ntp", "ntp/src/test/resources/com/owlcyberdefense/ntp/TestNtp.tdml");
    }

    #[test]
    fn test_dfdlschema_faketdl() {
        run_external_suite("faketdl", "faketdl/test/TestFakeTDL.tdml");
    }

    #[test]
    fn test_dfdlschema_png() {
        run_external_suite("PNG", "PNG/src/test/resources/com/mitre/png/PngSuite-2013jan13.tdml");
    }

    #[test]
    fn test_dfdlschema_magvar() {
        run_external_suite("MagVar", "MagVar/src/test/resources/com/tresys/magvar/magvar.tdml");
    }

    #[test]
    fn test_dfdlschema_jpeg() {
        run_external_suite("JPEG", "JPEG/src/test/resources/com/mitre/jpeg/Norway/Norway.tdml");
        run_external_suite("JPEG-main", "JPEG/src/test/resources/com/mitre/jpeg/jpeg.tdml");
    }

    #[test]
    #[ignore = "Upstream OwlCyberDefense gps-sps schema is an unfinished WIP (TestGpssps.scala comments out test_gpssps_01; gpssps.dfdl.xsd has an unclosed paren in outputValueCalc and references an undefined custom layer gpssps:parityLayer)"]
    fn test_dfdlschema_gps_sps() {
        run_external_suite("gps-sps", "gps-sps/src/test/resources/com/owlcyberdefense/gpssps/TestGpssps.tdml");
    }

    #[test]
    fn test_dfdlschema_ethernetip() {
        run_external_suite("ethernetIP", "ethernetIP/src/test/resources/com/owlcyberdefense/dfdl/testEthernet.tdml");
        run_external_suite("ethernetIP-address", "ethernetIP/src/test/resources/com/owlcyberdefense/dfdl/testIPAddress.tdml");
    }

    #[test]
    fn test_dfdlschema_pcap() {
        run_external_suite("PCAP", "PCAP/src/test/resources/com/tresys/pcap/pcap.tdml");
    }

    #[test]
    #[ignore = "Upstream PCAP2 test_udp_fragmented is commented out in TestPCAP2.scala; udp-fragmented.pcap.xml is a stub (<PCAP><!-- JUST A STUB FOR NOW --></PCAP>)"]
    fn test_dfdlschema_pcap2() {
        run_external_suite("PCAP2", "PCAP/src/test/resources/com/tresys/pcap/pcap2.tdml");
    }

    #[test]
    fn test_dfdlschema_syslog() {
        run_external_suite("Syslog", "Syslog/src/test/resources/com/owlcyberdefense/syslog/testsSyslog.tdml");
        run_external_suite("Syslog-Solarwinds", "Syslog/src/test/resources/com/owlcyberdefense/syslog/testsSolarwinds.tdml");
    }

    #[test]
    fn test_dfdlschema_csv() {
        run_external_suite("CSV", "CSV/test/csv.tdml");
    }

    #[test]
    fn test_dfdlschema_bmp() {
        run_external_suite("BMP", "BMP/src/test/resources/com/mitre/bmp/Marbles/Marbles.tdml");
    }

    #[test]
    fn test_dfdlschema_tcp_message() {
        run_external_suite("tcpMessage", "tcpMessage/src/test/resources/io/github/dfdlschemas/tcpMessage/TestTcpMessage.tdml");
    }

    #[test]
    fn test_dfdlschema_envelope_payload() {
        run_external_suite("envelope-payload", "envelope-payload/src/test/resources/io/github/dfdlschemas/envelopepayload/TestEnvelopepayload.tdml");
    }

    #[test]
    fn test_dfdlschema_gif() {
        run_external_suite("GIF", "GIF/src/test/resources/com/mitre/gif/gif.tdml");
    }

    #[test]
    fn test_arbitrary_precision_integer_and_non_negative_integer_above_64_bits() {
        let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"
                 binaryNumberRep="binary" textNumberRep="standard"
                 textStandardDecimalSeparator="." textStandardGroupingSeparator=","
                 textStandardInfinityRep="Inf" textStandardNaNRep="NaN"
                 textStandardExponentRep="E"/>
    <xs:element name="BigInts">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="binSigned" type="xs:integer" dfdl:length="16"/>
                <xs:element name="binUnsigned" type="xs:nonNegativeInteger" dfdl:length="16"/>
                <xs:element name="txtSigned" type="xs:integer"
                            dfdl:representation="text" dfdl:lengthKind="delimited" dfdl:terminator=","/>
                <xs:element name="txtUnsigned" type="xs:nonNegativeInteger"
                            dfdl:representation="text" dfdl:lengthKind="delimited" dfdl:terminator=";"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let compiler = dfdl_schema::SchemaCompiler::new();
        let schema = compiler.compile_str(xsd).expect("schema compile");

        let mut payload = Vec::new();
        // -1 as 128-bit two's complement big-endian signed integer
        payload.extend_from_slice(&[0xFFu8; 16]);
        // 2^128 - 1 as 128-bit big-endian unsigned integer = 340282366920938463463374607431768211455
        payload.extend_from_slice(&[0xFFu8; 16]);
        payload.extend_from_slice(b"-123456789012345678901234567890,");
        payload.extend_from_slice(b"987654321098765432109876543210;");

        let mut reader = dfdl_core::io::bitstream::BitReader::new(
            dfdl_core::io::source::SliceByteSource::new(&payload),
            dfdl_core::io::traits::BitOrder::MostSignificantBitFirst,
            dfdl_core::io::traits::ByteOrder::BigEndian,
        );
        let mut parser = dfdl_core::kernel::ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().expect("parse BigInts");
        let root = doc.root.expect("root");
        let get_val = |name: &str| {
            root.children
                .iter()
                .find_map(|n| match n {
                    dfdl_core::infoset::tree::InfosetNode::Element(e)
                        if e.name.local_name == name =>
                    {
                        Some(format!("{}", match &e.state {
                            dfdl_core::infoset::state::ElementState::Value(v) => v,
                            other => panic!("unexpected state for {}: {:?}", name, other),
                        }))
                    }
                    _ => None,
                })
                .expect(name)
        };
        assert_eq!(get_val("binSigned"), "-1");
        assert_eq!(
            get_val("binUnsigned"),
            "340282366920938463463374607431768211455"
        );
        assert_eq!(get_val("txtSigned"), "-123456789012345678901234567890");
        assert_eq!(get_val("txtUnsigned"), "987654321098765432109876543210");
    }
