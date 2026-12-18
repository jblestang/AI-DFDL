//! Real-world DFDLSchemas repository conformance tests (MIL-STD-2045, PCAP, PNG, GIF, etc.).
//!
//! # Architecture Role
//!
//! Executes end-to-end TDML conformance suites sourced from the public
//! `DFDLSchemas` organization alongside a targeted >64-bit arbitrary-precision
//! integer regression test. Unlike isolated unit tests, these suites exercise
//! multi-file DFDL schemas, realistic binary/text framing, layering, choices,
//! discriminators, and unparsing round-trips against reference fixtures under
//! `crates/dfdl-tests/tests/dfdl_schemas/`.
//!
//! # Key Invariants
//!
//! - Every suite path is resolved relative to `CARGO_MANIFEST_DIR/tests/dfdl_schemas`
//!   so tests execute identically regardless of the caller's working directory.
//! - Each TDML run invokes `TdmlRunner::run_suite_with_base_dir` with `path.parent()`
//!   so relative `schemaLocation` imports and `<tdml:documentPart type="file">`
//!   references resolve relative to the `.tdml` file.
//! - Every active suite must execute at least one test case (`report.total > 0`),
//!   report zero unexpected failures (`report.failed == 0`), and satisfy
//!   `report.passed + report.xfailed == report.total`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Simple types: `xs:integer`, `xs:nonNegativeInteger`).
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length kinds and units).
//! - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) (Conformance).
//! - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) (TDML test suite execution).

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
use dfdl_core::schema::types::NodeId;
use dfdl_core::spec::{ConformanceLevel, FeatureProfile, DFDL_1_0_BASELINE};
use dfdl_core::types::{BitOffset, ByteOffset, InfosetPath, QName, SourceLocation};
use dfdl_core::util::{
    checked_add_usize, checked_div_usize, checked_mul_usize, get_checked, get_slice_checked,
};
use dfdl_xml::limits::XmlReaderLimits;
use dfdl_xml::{XmlEvent, XmlReader};

    /// Loads, parses, executes, and verifies an external `DFDLSchemas` TDML test suite.
    ///
    /// Resolves `rel_path` under `<CARGO_MANIFEST_DIR>/tests/dfdl_schemas`, parses
    /// the XML into a `TdmlTestSuite`, executes every test case in the suite with
    /// `base_dir` set to the `.tdml` file's parent directory, prints a diagnostic
    /// summary to `stderr`, and enforces strict test accounting invariants.
    ///
    /// # Arguments
    ///
    /// * `name` - Human-readable suite identifier used in log output and panic diagnostics.
    /// * `rel_path` - Path to the `.tdml` file relative to `tests/dfdl_schemas/`.
    ///
    /// # Panics
    ///
    /// Panics if the `.tdml` file does not exist, cannot be read or parsed as XML,
    /// executes zero test cases, produces any unexpected failure (`report.failed != 0`),
    /// or exhibits a `passed + xfailed != total` accounting mismatch.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    /// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
    fn run_external_suite(name: &str, rel_path: &str) {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        // Anchor fixture lookup to CARGO_MANIFEST_DIR so workspace-root and crate-root runs both resolve.
        let root_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dfdl_schemas");
        let path = root_dir.join(rel_path);
        // Fail loudly if the external TDML fixture directory is missing or uninitialized.
        assert!(path.exists(), "[DFDLSchemas] Suite {} not found at {:?}", name, path);
        let content = fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("[DFDLSchemas] Suite {} read error: {:?}", name, e));
        let suite = TdmlTestSuite::parse_xml(&content)
            .unwrap_or_else(|e| panic!("[DFDLSchemas] Suite {} parse XML error: {:?}", name, e));

        // Execute all cases (empty filter) using the `.tdml` parent directory for relative imports/files.
        let report = TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        eprintln!(
            "[DFDLSchemas] Suite {}: total={}, passed={}, xfailed={}, failed={}",
            name,
            report.total,
            report.passed,
            report.xfailed,
            report.failed
        );
        // Emit individual failure diagnostics before assertions so CI logs capture every failing case.
        for f in &report.failure_messages {
            eprintln!("  [FAIL] {}", f);
        }
        // Guard against silently empty suites (e.g. malformed TDML XML skipping all cases).
        assert!(report.total > 0, "Suite {} executed 0 test cases", name);
        // Reject any unexpected parser, unparser, infoset, or diagnostic mismatch.
        assert_eq!(
            report.failed, 0,
            "Suite {} had {} failures out of {} tests",
            name, report.failed, report.total
        );
        // Verify complete partitioning of executed cases into passed and expected-fail buckets.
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

    /// Runs the OwlCyberDefense `mil-std-2045` TDML suite.
    ///
    /// Exercises MIL-STD-2045 military header binary bit-fields, presence/recurrence
    /// indicators, string encodings, and complex conditional message structures.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157) (Bit-level binary lengths and alignment).
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choices and discriminators).
    #[test]
    fn test_dfdlschema_mil_std_2045() {
        run_external_suite("mil-std-2045", "mil-std-2045/src/test/resources/com/owlcyberdefense/mil-std-2045/milstd2045.tdml");
    }

    /// Runs the OwlCyberDefense `ntp` (Network Time Protocol) TDML suite.
    ///
    /// Validates fixed-width big-endian binary bit flags, integer fields, and
    /// 64-bit NTP timestamp framing against upstream test vectors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary number representations).
    #[test]
    fn test_dfdlschema_ntp() {
        run_external_suite("ntp", "ntp/src/test/resources/com/owlcyberdefense/ntp/TestNtp.tdml");
    }

    /// Runs the `faketdl` TDML suite.
    ///
    /// Covers tactical data link style bit-packed messages, binary integers,
    /// and conditional field presence rules defined in `TestFakeTDL.tdml`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Explicit and bit-level lengths).
    #[test]
    fn test_dfdlschema_faketdl() {
        run_external_suite("faketdl", "faketdl/test/TestFakeTDL.tdml");
    }

    /// Runs the MITRE `PNG` (`PngSuite-2013jan13`) TDML suite.
    ///
    /// Tests PNG signature validation, chunk length-prefixed framing, CRC/payload
    /// binary blocks, and choice dispatch over IHDR/PLTE/IDAT/IEND chunks.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthKind="explicit"` with expressions).
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice groups).
    #[test]
    fn test_dfdlschema_png() {
        run_external_suite("PNG", "PNG/src/test/resources/com/mitre/png/PngSuite-2013jan13.tdml");
    }

    /// Runs the Tresys `MagVar` (World Magnetic Model coefficient) TDML suite.
    ///
    /// Exercises delimited and fixed-width ASCII numeric table parsing,
    /// whitespace/line-ending framing, and floating-point text conversions.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text number representations).
    #[test]
    fn test_dfdlschema_magvar() {
        run_external_suite("MagVar", "MagVar/src/test/resources/com/tresys/magvar/magvar.tdml");
    }

    /// Runs both MITRE `JPEG` TDML suites (`Norway.tdml` and `jpeg.tdml`).
    ///
    /// Validates JPEG marker framing, variable-length segment payloads, entropy-coded
    /// scan boundaries, and multi-file test vectors across both test suites.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length calculation for binary segments).
    #[test]
    fn test_dfdlschema_jpeg() {
        // Run the Norway JPEG regression suite first, then the primary JPEG suite.
        run_external_suite("JPEG", "JPEG/src/test/resources/com/mitre/jpeg/Norway/Norway.tdml");
        run_external_suite("JPEG-main", "JPEG/src/test/resources/com/mitre/jpeg/jpeg.tdml");
    }

    /// Runs the OwlCyberDefense `gps-sps` TDML suite (currently `#[ignore]`).
    ///
    /// Kept ignored because the upstream schema (`gpssps.dfdl.xsd`) is an unfinished
    /// WIP with invalid `outputValueCalc` syntax and an undefined `gpssps:parityLayer`
    /// Daffodil layer extension.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (Custom layer extensions).
    #[test]
    #[ignore = "Upstream OwlCyberDefense gps-sps schema is an unfinished WIP (TestGpssps.scala comments out test_gpssps_01; gpssps.dfdl.xsd has an unclosed paren in outputValueCalc and references an undefined custom layer gpssps:parityLayer)"]
    fn test_dfdlschema_gps_sps() {
        run_external_suite("gps-sps", "gps-sps/src/test/resources/com/owlcyberdefense/gpssps/TestGpssps.tdml");
    }

    /// Runs both OwlCyberDefense `ethernetIP` TDML suites (`testEthernet.tdml` and `testIPAddress.tdml`).
    ///
    /// Verifies Ethernet/IP packet header bitfields, MAC/IPv4 address formatting,
    /// `inputValueCalc` / `outputValueCalc` expressions, and byte-order handling.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc` and `dfdl:outputValueCalc`).
    #[test]
    fn test_dfdlschema_ethernetip() {
        // Execute Ethernet frame suite followed by the IP address formatting sub-suite.
        run_external_suite("ethernetIP", "ethernetIP/src/test/resources/com/owlcyberdefense/dfdl/testEthernet.tdml");
        run_external_suite("ethernetIP-address", "ethernetIP/src/test/resources/com/owlcyberdefense/dfdl/testIPAddress.tdml");
    }

    /// Runs the Tresys `PCAP` primary TDML suite (`pcap.tdml`).
    ///
    /// Exercises PCAP global header endianness switching, per-packet length-prefixed
    /// capture records, and layered IPv4/TCP/UDP/ICMP dissector schemas.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Dynamic `byteOrder` expressions).
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Protocol choice dispatch).
    #[test]
    fn test_dfdlschema_pcap() {
        run_external_suite("PCAP", "PCAP/src/test/resources/com/tresys/pcap/pcap.tdml");
    }

    /// Runs the Tresys `PCAP2` TDML suite (`pcap2.tdml`, currently `#[ignore]`).
    ///
    /// Kept ignored because upstream `TestPCAP2.scala` disables `test_udp_fragmented`
    /// and ships `udp-fragmented.pcap.xml` as an unimplemented stub infoset.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    #[test]
    #[ignore = "Upstream PCAP2 test_udp_fragmented is commented out in TestPCAP2.scala; udp-fragmented.pcap.xml is a stub (<PCAP><!-- JUST A STUB FOR NOW --></PCAP>)"]
    fn test_dfdlschema_pcap2() {
        run_external_suite("PCAP2", "PCAP/src/test/resources/com/tresys/pcap/pcap2.tdml");
    }

    /// Runs both OwlCyberDefense `Syslog` TDML suites (`testsSyslog.tdml` and `testsSolarwinds.tdml`).
    ///
    /// Validates RFC 5424/3164 syslog header delimiters, structured-data fields,
    /// optional parameters, and SolarWinds variant log messages.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Initiator and terminator delimiters).
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (Sequence separators).
    #[test]
    fn test_dfdlschema_syslog() {
        // Cover both standard Syslog test vectors and SolarWinds extension cases.
        run_external_suite("Syslog", "Syslog/src/test/resources/com/owlcyberdefense/syslog/testsSyslog.tdml");
        run_external_suite("Syslog-Solarwinds", "Syslog/src/test/resources/com/owlcyberdefense/syslog/testsSolarwinds.tdml");
    }

    /// Runs the `CSV` TDML suite (`CSV/test/csv.tdml`).
    ///
    /// Exercises record-level newline terminators, comma separators, header/body
    /// repeating sequences, and CSV field escaping/quoting rules.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text string escaping schemes).
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (Sequence separator policies).
    #[test]
    fn test_dfdlschema_csv() {
        run_external_suite("CSV", "CSV/test/csv.tdml");
    }

    /// Runs the MITRE `BMP` (`Marbles.tdml`) TDML suite.
    ///
    /// Tests little-endian bitmap file headers, DIB info headers, color tables,
    /// and pixel array binary parsing/unparsing on sample `.bmp` fixtures.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Little-endian binary integers).
    #[test]
    fn test_dfdlschema_bmp() {
        run_external_suite("BMP", "BMP/src/test/resources/com/mitre/bmp/Marbles/Marbles.tdml");
    }

    /// Runs the `tcpMessage` TDML suite (`TestTcpMessage.tdml`).
    ///
    /// Validates length-prefixed TCP framing messages and binary/text payload
    /// boundaries across upstream `dfdlschemas/tcpMessage` cases.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthKind="explicit"`).
    #[test]
    fn test_dfdlschema_tcp_message() {
        run_external_suite("tcpMessage", "tcpMessage/src/test/resources/io/github/dfdlschemas/tcpMessage/TestTcpMessage.tdml");
    }

    /// Runs the `envelope-payload` TDML suite (`TestEnvelopepayload.tdml`).
    ///
    /// Tests generic outer envelope framing paired with inner payload dispatch
    /// across schemas using `dfdlschemas/envelope-payload`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice-based payload dispatch).
    #[test]
    fn test_dfdlschema_envelope_payload() {
        run_external_suite("envelope-payload", "envelope-payload/src/test/resources/io/github/dfdlschemas/envelopepayload/TestEnvelopepayload.tdml");
    }

    /// Runs the MITRE `GIF` TDML suite (`gif.tdml`).
    ///
    /// Validates GIF87a/GIF89a headers, logical screen descriptors, packed bit-fields,
    /// color tables, extension blocks, and sub-block terminator framing.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157) (Bit-packed fields).
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Repeating arrays and stop values).
    #[test]
    fn test_dfdlschema_gif() {
        run_external_suite("GIF", "GIF/src/test/resources/com/mitre/gif/gif.tdml");
    }

    /// Verifies arbitrary-precision parsing for `xs:integer` and `xs:nonNegativeInteger` above 64 bits.
    ///
    /// Compiles a schema containing both 16-byte (128-bit) big-endian binary integers
    /// (`dfdl:length="16"`, `lengthUnits="bytes"`) and delimited UTF-8 text integers
    /// (30-digit signed/unsigned decimals), then confirms `ParserEngine` preserves
    /// exact arbitrary-precision values without 64-bit truncation or overflow.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Supported simple types `xs:integer` and `xs:nonNegativeInteger`).
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text numbers).
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary two's complement and unsigned integers).
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Unbounded integer value space).
    #[test]
    fn test_arbitrary_precision_integer_and_non_negative_integer_above_64_bits() {
        // Define a minimal BigInts sequence mixing 128-bit binary and 30-digit delimited text integers.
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

        // Arrange: compile the schema and construct the 4-field binary + text wire payload.
        let compiler = dfdl_schema::SchemaCompiler::new();
        let schema = compiler.compile_str(xsd).expect("schema compile");

        let mut payload = Vec::new();
        // -1 as 128-bit two's complement big-endian signed integer
        payload.extend_from_slice(&[0xFFu8; 16]);
        // 2^128 - 1 as 128-bit big-endian unsigned integer = 340282366920938463463374607431768211455
        payload.extend_from_slice(&[0xFFu8; 16]);
        // Append 30-digit signed decimal terminated by `,` (exceeds i64::MIN).
        payload.extend_from_slice(b"-123456789012345678901234567890,");
        // Append 30-digit unsigned decimal terminated by `;` (exceeds u64::MAX).
        payload.extend_from_slice(b"987654321098765432109876543210;");

        // Act: parse the payload from byte 0 using MSB-first big-endian bitstream order.
        let mut reader = dfdl_core::io::bitstream::BitReader::new(
            dfdl_core::io::source::SliceByteSource::new(&payload),
            dfdl_core::io::traits::BitOrder::MostSignificantBitFirst,
            dfdl_core::io::traits::ByteOrder::BigEndian,
        );
        let mut parser = dfdl_core::kernel::ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().expect("parse BigInts");
        let root = doc.root.expect("root");
        // Helper to extract and format each child element's parsed simple value by local name.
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
        // Assert: exact arbitrary-precision string renderings for all four elements.
        assert_eq!(get_val("binSigned"), "-1");
        assert_eq!(
            get_val("binUnsigned"),
            "340282366920938463463374607431768211455"
        );
        assert_eq!(get_val("txtSigned"), "-123456789012345678901234567890");
        assert_eq!(get_val("txtUnsigned"), "987654321098765432109876543210");
    }
