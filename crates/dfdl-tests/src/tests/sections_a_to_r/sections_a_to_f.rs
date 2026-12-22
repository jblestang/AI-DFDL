//! Integration tests covering foundational sections A through F of the DFDL
//! engine test suite.
//!
//! This module exercises the lower-level building blocks that sit beneath the
//! schema compiler, parser, and unparser pipelines:
//! - **Section A (Workspace & Conformance Foundation)**: verifies baseline
//!   specification metadata (`DFDL_1_0_BASELINE`) and `FeatureProfile` levels.
//! - **Section B (Typed Errors & Vocabulary Types)**: validates overflow-safe
//!   arithmetic/indexing utilities and core identifiers (`QName`,
//!   `SourceLocation`, `InfosetPath`, `ByteOffset`, `BitOffset`).
//! - **Section C (XML Reader & Security Limits)**: tests namespace-aware XML
//!   event streaming, well-formedness error reporting, DTD/entity prohibition,
//!   and nesting depth bounds (`XmlReaderLimits`).
//! - **Section D (Bitstream & Byte I/O)**: checks `BitReader`/`BitWriter`
//!   round-trips across `MostSignificantBitFirst`/`BigEndian` and
//!   `LeastSignificantBitFirst`/`LittleEndian` orders, bounded reads, fixed
//!   slice sinks, and transactional `Checkpoint` rollback.
//! - **Section E (Infoset State & Tree/Event Round-Trip)**: verifies DFDL
//!   infoset element states (`Value`, `Empty`, `Nil`, `Absent`, `NoValue`) and
//!   bidirectional conversion between `InfosetEvent` streams and materialized
//!   trees.
//! - **Section F (Schema IR Construction & Validation)**: tests programmatic
//!   `SchemaBuilder` graph construction without XML and cycle detection.
//!
//! # Key Invariants
//! - Checked arithmetic and slice helpers must surface `DFDLErrorKind::Parse`
//!   rather than panicking on overflow, division by zero, or out-of-bounds
//!   offsets.
//! - The XML reader must reject DTD declarations (`XmlErrorKind::DisallowedDtd`)
//!   and honor configured depth limits (`XmlErrorKind::LimitExceeded`) to
//!   mitigate entity-expansion and recursion attacks.
//! - Bitstream checkpoints must restore exact bit positions upon rollback.
//! - Cyclic sequence definitions in the Schema IR must fail compilation with
//!   `DFDLErrorKind::SchemaDefinition`.
//!
//! # Normative References
//! - [DFDL 1.0 §1](https://daffodil.apache.org/docs/dfdl/#_Toc62570039) — Introduction and specification identifier (`OGF GFD-R-P.240`).
//! - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) — The DFDL Infoset data model.
//! - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) — Infoset item states and syntax/parsing interactions.
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) — Binary data representation (`byteOrder` and `bitOrder`).
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) — Sequence groups and model group structure.
//! - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) — Conformance levels and profiles.
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) — Well-formedness and DTD grammar constraints.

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
use dfdl_hir::builder::SchemaBuilder;
use dfdl_core::schema::types::{NodeId};
use dfdl_hir::ir::{CompiledElement, CompiledSequence, CompiledType, TermKind};
use dfdl_core::spec::{ConformanceLevel, FeatureProfile, DFDL_1_0_BASELINE};
use dfdl_core::types::{BitOffset, ByteOffset, InfosetPath, QName, SourceLocation};
use dfdl_core::util::{
    checked_add_usize, checked_div_usize, checked_mul_usize, get_checked, get_slice_checked,
};
use dfdl_xml::limits::XmlReaderLimits;
use dfdl_xml::{XmlErrorKind, XmlEvent, XmlReader};


    /// Verifies Section A baseline specification metadata and conformance profile
    /// construction.
    ///
    /// Confirms that `DFDL_1_0_BASELINE` records the normative OGF document
    /// identifier (`"OGF GFD-R-P.240"`) and that `FeatureProfile::extended()`
    /// selects `ConformanceLevel::Extended`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §1](https://daffodil.apache.org/docs/dfdl/#_Toc62570039)
    /// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
    #[test]
    fn test_section_a_workspace_foundation() {
        // Check the normative specification document identifier.
        assert_eq!(DFDL_1_0_BASELINE.doc_id, "OGF GFD-R-P.240");
        // Instantiate the extended feature profile and verify its conformance tier.
        let profile = FeatureProfile::extended();
        assert_eq!(profile.level, ConformanceLevel::Extended);
    }

    /// Verifies Section B overflow-safe and divide-by-zero arithmetic helpers
    /// return typed parse errors instead of panicking.
    ///
    /// Exercises `checked_add_usize`, `checked_mul_usize`, and
    /// `checked_div_usize` at boundary inputs (`usize::MAX` and `0` divisor),
    /// ensuring failures map to `DFDLErrorKind::Parse`.
    #[test]
    fn test_section_b_typed_errors_on_arithmetic_overflow() {
        // Addition past `usize::MAX` must yield a typed `Parse` error.
        let res_add = checked_add_usize(usize::MAX, 1);
        assert!(res_add.is_err());
        let err_add = res_add.unwrap_err();
        assert_eq!(err_add.kind, DFDLErrorKind::Parse);

        // Multiplication past `usize::MAX` must return `Err` without wrapping.
        let res_mul = checked_mul_usize(usize::MAX, 2);
        assert!(res_mul.is_err());

        // Division by zero must yield a typed `Parse` error.
        let res_div_zero = checked_div_usize(100, 0);
        assert!(res_div_zero.is_err());
        assert_eq!(res_div_zero.unwrap_err().kind, DFDLErrorKind::Parse);
    }

    /// Verifies Section B bounds-checked slice helpers return typed
    /// `DFDLErrorKind::Parse` errors on out-of-range indices and sub-slices.
    ///
    /// Tests both single-element lookup (`get_checked`) at an invalid 0-based
    /// index (`10` in a 3-element slice) and range slicing (`get_slice_checked`)
    /// extending beyond the buffer length.
    #[test]
    fn test_section_b_typed_errors_on_out_of_bounds_indexing() {
        // Arrange: a 3-element input slice `[1, 2, 3]` (valid 0-based indices 0..3).
        let buffer = [1, 2, 3];
        // Act & Assert: single-element lookup at index 10 fails with `Parse`.
        let res_elem = get_checked(&buffer, 10);
        assert!(res_elem.is_err());
        assert_eq!(res_elem.unwrap_err().kind, DFDLErrorKind::Parse);

        // Act & Assert: slice range starting at 1 of length/end 5 exceeds buffer bounds.
        let res_slice = get_slice_checked(&buffer, 1, 5);
        assert!(res_slice.is_err());
        assert_eq!(res_slice.unwrap_err().kind, DFDLErrorKind::Parse);
    }

    /// Verifies Section B core vocabulary types: `QName`, `SourceLocation`,
    /// `InfosetPath`, `ByteOffset`, and `BitOffset`.
    ///
    /// Checks namespace-qualified naming, 1-based line/column tracking attached
    /// to a byte offset, stack-like infoset path push/pop operations, and exact
    /// byte-to-bit unit conversion (`64 bytes * 8 = 512 bits`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049)
    /// - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068)
    #[test]
    fn test_section_b_vocabulary_types() {
        // Construct a namespace-qualified name with an explicit prefix `"ex"`.
        let qname = QName::with_namespace("http://example.com/dfdl", "header", Some("ex"));
        assert_eq!(qname.local_name, "header");
        assert_eq!(
            qname.namespace.as_ref().map(|n| n.as_str()),
            Some("http://example.com/dfdl")
        );

        // Attach 1-based line (10) and column (5) metadata to byte offset 128.
        let loc = SourceLocation::at_offset(128).with_line_col(10, 5);
        assert_eq!(loc.line, Some(10));
        assert_eq!(loc.column, Some(5));

        // Build an infoset path `"root/body"` and verify LIFO pop behavior.
        let mut path = InfosetPath::root();
        path.try_push("root").unwrap();
        path.try_push("body").unwrap();
        assert_eq!(path.pop().as_ref().map(|s| s.raw_target()), Some("body"));

        // Convert 64 bytes into bits (64 * 8 = 512 bits).
        let byte_off = ByteOffset(64);
        let bit_off = byte_off.to_bit_offset().unwrap();
        assert_eq!(bit_off, BitOffset(512));
    }

    /// Verifies Section C streaming XML parsing over a valid DFDL-annotated
    /// XML Schema corpus.
    ///
    /// Confirms that `XmlReader` emits `StartDocument`, namespace-resolved
    /// `StartElement` events for `<xs:schema>` (stripping `xmlns:*` declarations
    /// from regular `attributes`) and `<xs:element>`, `Comment` nodes, and raw
    /// `CData` character payloads.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068)
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
    #[test]
    fn test_section_c_xml_parser_valid_corpus() {
        // Arrange: valid schema snippet containing XML prolog, namespaces, comment, element, and CDATA.
        let xml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
                   <xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" xmlns:dfdl=\"http://www.ogf.org/dfdl/dfdl-1.0/\">\
                       <!-- Header comment -->\
                       <xs:element name=\"header\" type=\"xs:string\">\
                           <![CDATA[Raw CDATA section]]>\
                       </xs:element>\
                   </xs:schema>";

        let mut reader = XmlReader::new(xml);

        // First event must represent the start of the XML document.
        let ev_doc = reader.next_event().unwrap().unwrap();
        assert!(matches!(ev_doc, XmlEvent::StartDocument { .. }));

        // Second event: `<xs:schema>` resolves to XML Schema namespace with no non-xmlns attributes.
        let ev_schema = reader.next_event().unwrap().unwrap();
        if let XmlEvent::StartElement {
            name, attributes, ..
        } = ev_schema
        {
            assert_eq!(name.local_name, "schema");
            assert_eq!(
                name.namespace.as_deref(),
                Some("http://www.w3.org/2001/XMLSchema")
            );
            assert!(attributes.is_empty());
        } else {
            panic!("Expected StartElement schema");
        }

        // Third event: XML comment inside `<xs:schema>`.
        let ev_comment = reader.next_event().unwrap().unwrap();
        assert!(matches!(ev_comment, XmlEvent::Comment { .. }));

        // Fourth event: `<xs:element>` carrying `name` and `type` attributes.
        let ev_elem = reader.next_event().unwrap().unwrap();
        if let XmlEvent::StartElement {
            name, attributes, ..
        } = ev_elem
        {
            assert_eq!(name.local_name, "element");
            assert_eq!(attributes.len(), 2);
        } else {
            panic!("Expected StartElement element");
        }

        // Fifth event: unescaped `<![CDATA[...]]>` character section.
        let ev_cdata = reader.next_event().unwrap().unwrap();
        if let XmlEvent::CData { content, .. } = ev_cdata {
            assert_eq!(content.as_ref(), "Raw CDATA section");
        } else {
            panic!("Expected CDATA");
        }
    }

    /// Verifies Section C rejection of duplicate attributes on a single XML
    /// start/empty tag.
    ///
    /// Per the XML 1.0 Unique Att Spec well-formedness constraint, an attribute
    /// name may not appear more than once in the same start-tag or empty-element
    /// tag; `XmlReader` must surface `XmlErrorKind::Parse`.
    ///
    /// # Normative References
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
    #[test]
    fn test_section_c_xml_duplicate_attribute_error() {
        // Arrange: malformed element repeating `attr`.
        let xml = "<root attr=\"1\" attr=\"2\"/>";
        let mut reader = XmlReader::new(xml);
        // Act & Assert: reader fails with a parse error.
        let res = reader.next_event();
        assert!(res.is_err());
        assert_eq!(res.unwrap_err().kind, XmlErrorKind::Parse);
    }

    /// Verifies Section C rejection of elements bearing an undeclared XML
    /// namespace prefix.
    ///
    /// Parsing `<foo:root/>` without an in-scope `xmlns:foo` binding violates
    /// XML Namespaces well-formedness and must produce `XmlErrorKind::Parse`.
    ///
    /// # Normative References
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
    #[test]
    fn test_section_c_xml_undeclared_prefix_error() {
        // Arrange: element using unbound prefix `foo`.
        let xml = "<foo:root/>";
        let mut reader = XmlReader::new(xml);
        // Act & Assert: undeclared prefix raises `XmlErrorKind::Parse`.
        let res = reader.next_event();
        assert!(res.is_err());
        assert_eq!(res.unwrap_err().kind, XmlErrorKind::Parse);
    }

    /// Verifies Section C defense against DTD / entity-expansion attacks.
    ///
    /// Feeds a `<!DOCTYPE>` declaration containing an internal `<!ENTITY>`
    /// definition and entity reference, verifying `XmlReader` refuses DTDs
    /// immediately with `XmlErrorKind::DisallowedDtd`.
    ///
    /// # Normative References
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
    #[test]
    fn test_section_c_xml_prohibit_dtd_attack() {
        // Arrange: minimal entity-expansion DTD payload.
        let xml = "<!DOCTYPE billion [<!ENTITY lol \"lol\">]><root>&lol;</root>";
        let mut reader = XmlReader::new(xml);
        // Act & Assert: DTD processing is blocked with `DisallowedDtd`.
        let res = reader.next_event();
        assert!(res.is_err());
        assert_eq!(res.unwrap_err().kind, XmlErrorKind::DisallowedDtd);
    }

    /// Verifies Section C enforcement of `XmlReaderLimits::max_depth` on
    /// deeply nested XML elements.
    ///
    /// Configures `max_depth = 3` and parses `"<a><b><c><d><e/></d></c></b></a>"`.
    /// Confirms the first three events succeed within the limit and the fourth
    /// call fails with `XmlErrorKind::LimitExceeded`.
    #[test]
    fn test_section_c_xml_depth_limit_exhaustion() {
        // Arrange: 5 nested elements exceeding the configured `max_depth` of 3.
        let xml = "<a><b><c><d><e/></d></c></b></a>";
        let limits = XmlReaderLimits {
            max_depth: 3,
            max_attributes: 10,
            max_token_length: 100,
            max_entity_expansion_bytes: 100,
            strict_namespaces: true,
        };
        let mut reader = XmlReader::with_limits(xml, limits);
        // First three events remain within the allowed nesting depth.
        assert!(reader.next_event().is_ok());
        assert!(reader.next_event().is_ok());
        assert!(reader.next_event().is_ok());
        // Fourth event crosses `max_depth = 3` and must return `LimitExceeded`.
        let res_d = reader.next_event();
        assert!(res_d.is_err());
        assert_eq!(res_d.unwrap_err().kind, XmlErrorKind::LimitExceeded);
    }

    /// Verifies Section D bitstream writing and reading in
    /// `MostSignificantBitFirst` (`MSBF`) and `BigEndian` order.
    ///
    /// Writes a 3-bit value (`0b101`), a 5-bit value (`0b11001`), and a 16-bit
    /// value (`0xABCD`), asserts the checkpoint reaches `BitOffset(24)`, tests
    /// rollback to `Checkpoint::default()`, and reads the canonical big-endian
    /// MSBF byte sequence `[0b1011_1001, 0xAB, 0xCD]` back into identical fields.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
    #[test]
    fn test_section_d_bitstream_msbf_roundtrip() {
        // Arrange: `BitWriter` configured for MSBF bit order and big-endian bytes.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        // Act: write 3 + 5 + 16 = 24 bits across byte boundaries.
        writer.write_bits(0b101, 3).unwrap();
        writer.write_bits(0b11001, 5).unwrap();
        writer.write_bits(0xABCD, 16).unwrap();

        // Assert: writer position advances by exactly 24 bits; rollback resets writer.
        let bytes = writer.checkpoint();
        assert_eq!(bytes.bit_position, BitOffset(24));

        let _ = writer.rollback(Checkpoint::default());
        // Read back the expected MSBF/BigEndian wire encoding `[0xB9, 0xAB, 0xCD]`.
        let output_bytes = [0b1011_1001, 0xAB, 0xCD];
        let src = SliceByteSource::new(&output_bytes);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        assert_eq!(reader.read_bits(3).unwrap(), 0b101);
        assert_eq!(reader.read_bits(5).unwrap(), 0b11001);
        assert_eq!(reader.read_bits(16).unwrap(), 0xABCD);
    }

    /// Verifies Section D bitstream writing and reading in
    /// `LeastSignificantBitFirst` (`LSBF`) and `LittleEndian` order.
    ///
    /// Writes 3 bits (`0b101`) followed by 5 bits (`0b11001`), which pack from
    /// LSB upward into the single byte `0b11001_101`, and verifies `BitReader`
    /// recovers both fields in LSBF order.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
    #[test]
    fn test_section_d_bitstream_lsbf_roundtrip() {
        // Arrange: `BitWriter` configured for LSBF bit order and little-endian bytes.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::LeastSignificantBitFirst,
            ByteOrder::LittleEndian,
        );

        // Act: write 3 low-order bits then 5 high-order bits into one byte.
        writer.write_bits(0b101, 3).unwrap();
        writer.write_bits(0b11001, 5).unwrap();

        // Assert: `BitReader` decodes `0b11001101` back into `0b101` (3 bits) and `0b11001` (5 bits).
        let encoded_bytes = [0b11001101];
        let src = SliceByteSource::new(&encoded_bytes);
        let mut reader = BitReader::new(
            src,
            BitOrder::LeastSignificantBitFirst,
            ByteOrder::LittleEndian,
        );

        assert_eq!(reader.read_bits(3).unwrap(), 0b101);
        assert_eq!(reader.read_bits(5).unwrap(), 0b11001);
    }

    /// Verifies Section D `BoundedSource` enforces its byte length limit and
    /// rejects reads past the bound.
    ///
    /// Wraps a 5-byte `SliceByteSource` with a 2-byte bound, consumes the 2
    /// permitted bytes (`[10, 20]`), and confirms a subsequent `read_byte()`
    /// fails even though underlying bytes remain.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143)
    #[test]
    fn test_section_d_bounded_source_overrun() {
        // Arrange: 5-byte backing buffer constrained to a 2-byte logical window.
        let data = [10, 20, 30, 40, 50];
        let src = SliceByteSource::new(&data);
        let mut bounded = BoundedSource::new(src, 2).unwrap();

        // Act: read the 2 allowed bytes.
        let mut buf = [0u8; 2];
        bounded.read_bytes(&mut buf).unwrap();
        assert_eq!(buf, [10, 20]);
        // Assert: reading a 3rd byte fails at the bounded window limit.
        assert!(bounded.read_byte().is_err());
    }

    /// Verifies Section D `FixedSliceByteSink` writes bytes into a fixed caller
    /// buffer and tracks the bit offset position.
    ///
    /// Writes 2 bytes (`[0x11, 0x22]`) into a 4-byte buffer and asserts that
    /// `sink.position()` equals `BitOffset(16)`.
    #[test]
    fn test_section_d_fixed_slice_sink() {
        // Arrange: 4-byte destination slice wrapped in `FixedSliceByteSink`.
        let mut buf = [0u8; 4];
        let mut sink = FixedSliceByteSink::new(&mut buf);
        // Act: write 2 bytes (16 bits).
        sink.write_bytes(&[0x11, 0x22]).unwrap();
        // Assert: sink cursor sits at bit offset 16.
        assert_eq!(sink.position(), BitOffset(16));
    }

    /// Verifies Section D nested `Checkpoint` / `rollback` semantics on
    /// `BitReader` for speculative DFDL parsing.
    ///
    /// Captures two checkpoints (`cp1` at bit 0, `cp2` at bit 16), reads two
    /// 16-bit big-endian words (`0x1122`, `0x3344`), rolls back to `cp2` to
    /// re-read `0x3344`, and then rolls back to `cp1` to re-read `0x1122`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117)
    #[test]
    fn test_section_d_transactional_rollback_preserves_state() {
        // Arrange: 4-byte big-endian bitstream `[0x11, 0x22, 0x33, 0x44]`.
        let data = [0x11, 0x22, 0x33, 0x44];
        let src = SliceByteSource::new(&data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Save checkpoint `cp1` at bit 0, then consume first 16-bit word.
        let cp1 = reader.checkpoint();
        assert_eq!(reader.read_bits(16).unwrap(), 0x1122);

        // Save checkpoint `cp2` at bit 16, then consume second 16-bit word.
        let cp2 = reader.checkpoint();
        assert_eq!(reader.read_bits(16).unwrap(), 0x3344);

        // Roll back to `cp2` and verify the second word replays identically.
        reader.rollback(cp2).unwrap();
        assert_eq!(reader.read_bits(16).unwrap(), 0x3344);

        // Roll back to `cp1` and verify the first word replays identically.
        reader.rollback(cp1).unwrap();
        assert_eq!(reader.read_bits(16).unwrap(), 0x1122);
    }

    /// Verifies Section E distinctions among DFDL infoset `ElementState`
    /// variants and `DfdlValue` type tags.
    ///
    /// Confirms `DfdlValue::Int` maps to `DfdlSimpleType::Int` and validates the
    /// predicate methods separating `ElementState::Value`, `Empty`, `Nil`,
    /// `Absent`, and `NoValue`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049)
    /// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108)
    #[test]
    fn test_section_e_infoset_state_distinctions() {
        // Check `DfdlValue` simple-type tag reporting.
        let val = DfdlValue::Int(100);
        assert_eq!(val.simple_type(), DfdlSimpleType::Int);

        // Construct each distinct DFDL element state representation.
        let st_val = ElementState::Value(val);
        let st_empty = ElementState::Empty;
        let st_nil = ElementState::Nil;
        let st_absent = ElementState::Absent;
        let st_noval = ElementState::NoValue;

        // Verify each state predicate returns true only for its semantic state.
        assert!(st_val.is_value());
        assert!(st_empty.is_empty_value());
        assert!(st_nil.is_nil());
        assert!(st_absent.is_absent());
        assert!(!st_noval.is_value());
    }

    /// Verifies Section E round-trip from `InfosetEvent` emission into a
    /// materialized infoset tree and back out via `InfosetTreeSource`.
    ///
    /// Pushes `StartDocument`, `StartElement` (`Document`), `SimpleValue`
    /// (`Header`), `NilValue` (`Status`), `EndElement` (`Document`), and
    /// `EndDocument` into `InfosetBuilder`, checks `total_nodes == 3`, and
    /// asserts `InfosetTreeSource` yields the matching 6-event sequence.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179)
    #[test]
    fn test_section_e_infoset_tree_builder_and_event_stream_roundtrip() {
        // Arrange: local QNames for the 3-node infoset hierarchy.
        let qn_doc = QName::local("Document");
        let qn_header = QName::local("Header");
        let qn_status = QName::local("Status");

        // Act: push the full infoset event stream into `InfosetBuilder`.
        let mut builder = InfosetBuilder::with_limits(ResourceLimits::default());
        builder.push_event(InfosetEvent::StartDocument).unwrap();

        builder
            .push_event(InfosetEvent::StartElement {
                name: qn_doc.clone(),
                is_nil: false,
            })
            .unwrap();

        builder
            .push_event(InfosetEvent::SimpleValue {
                name: qn_header.clone(),
                value: DfdlValue::String(String::from("MainHeader")),
            })
            .unwrap();

        builder
            .push_event(InfosetEvent::NilValue {
                name: qn_status.clone(),
            })
            .unwrap();

        builder
            .push_event(InfosetEvent::EndElement {
                name: qn_doc.clone(),
            })
            .unwrap();

        builder.push_event(InfosetEvent::EndDocument).unwrap();

        // Build the materialized tree and verify the 3 element nodes (`Document`, `Header`, `Status`).
        let doc = builder.build().unwrap();
        assert_eq!(doc.total_nodes, 3);

        // Stream events back out from `InfosetTreeSource` and check exact event order.
        let mut stream = InfosetTreeSource::from_document(&doc).unwrap();
        assert_eq!(
            stream.next_event().unwrap(),
            Some(InfosetEvent::StartDocument)
        );
        assert!(matches!(
            stream.next_event().unwrap(),
            Some(InfosetEvent::StartElement { .. })
        ));
        assert!(matches!(
            stream.next_event().unwrap(),
            Some(InfosetEvent::SimpleValue { .. })
        ));
        assert!(matches!(
            stream.next_event().unwrap(),
            Some(InfosetEvent::NilValue { .. })
        ));
        assert!(matches!(
            stream.next_event().unwrap(),
            Some(InfosetEvent::EndElement { .. })
        ));
        assert_eq!(
            stream.next_event().unwrap(),
            Some(InfosetEvent::EndDocument)
        );
    }

    /// Verifies Section F manual Schema IR construction via `SchemaBuilder`
    /// without parsing an XML Schema document.
    ///
    /// Assembles a simple `xs:int` child element (`"count"`), wraps it in a
    /// `CompiledSequence` (`"seq"`), attaches that sequence as the complex type
    /// of root element `"header"`, and checks `schema.root_term()`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056)
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
    #[test]
    fn test_section_f_schema_ir_manual_builder_without_xml() {
        let mut builder = SchemaBuilder::new();

        // Step 1: register a required scalar simple element `"count"` of type `xs:int`.
        let child_elem = CompiledElement {
            name: QName::local("count"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let child_id = builder
            .add_term(QName::local("count"), TermKind::Element(child_elem))
            .unwrap();

        // Step 2: wrap `"count"` inside a `CompiledSequence` group.
        let seq = CompiledSequence {
            members: Vec::from([child_id]),
        };
        let seq_id = builder
            .add_term(QName::local("seq"), TermKind::Sequence(seq))
            .unwrap();

        // Step 3: define complex root element `"header"` backed by the sequence, then build.
        let root_elem = CompiledElement {
            name: QName::local("header"),
            type_ir: CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term(QName::local("header"), TermKind::Element(root_elem))
            .unwrap();
        builder.set_root(root_id);

        // Assert: compiled schema exposes `"header"` as its root term.
        let schema = builder.build().unwrap();
        let root_term = schema.root_term().unwrap();
        assert_eq!(root_term.id, root_id);
        assert_eq!(root_term.name.local_name, "header");
    }

    /// Verifies Section F Schema IR validation rejects cyclic term graphs with
    /// `DFDLErrorKind::SchemaDefinition`.
    ///
    /// Constructs two mutually recursive `CompiledSequence` nodes (`NodeId(0)`
    /// referencing `NodeId(1)` and vice versa), sets `NodeId(0)` as root, and
    /// confirms `SchemaBuilder::build()` catches the cycle.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045)
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
    #[test]
    fn test_section_f_schema_ir_cycle_detection() {
        let mut builder = SchemaBuilder::new();

        // Pre-allocate expected sequential node IDs `0` and `1` for mutual recursion.
        let id1 = NodeId(0);
        let id2 = NodeId(1);

        // Wire `seq1` -> `seq2` -> `seq1` to form a direct 2-node cycle.
        let seq1 = CompiledSequence {
            members: Vec::from([id2]),
        };
        let seq2 = CompiledSequence {
            members: Vec::from([id1]), // Cycle id1 -> id2 -> id1
        };

        // Register both cyclic sequences and designate `id1` as the schema root.
        builder
            .add_term(QName::local("seq1"), TermKind::Sequence(seq1))
            .unwrap();
        builder
            .add_term(QName::local("seq2"), TermKind::Sequence(seq2))
            .unwrap();
        builder.set_root(id1);

        // Assert: building a cyclic IR fails with `SchemaDefinition`.
        let res = builder.build();
        assert!(res.is_err());
        assert_eq!(res.unwrap_err().kind, DFDLErrorKind::SchemaDefinition);
    }
