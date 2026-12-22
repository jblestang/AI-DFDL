//! Integration tests covering sections M through R of the DFDL engine test
//! suite.
//!
//! This module exercises advanced DFDL schema semantics, bidirectional
//! parser/unparser behavior, and processor hardening across the full
//! `SchemaCompiler` -> `ParserEngine` -> `InfosetDocument` -> `UnparserEngine`
//! pipeline:
//! - **Section M (Nillable Elements)**: verifies literal-value nil matching
//!   (`dfdl:nilKind="literalValue"`, `dfdl:nilValue="NULL"`), `ElementState::Nil`
//!   emission, non-nil integer parsing, and fixed-length padded unparsing.
//! - **Section N (Alignment & Text Trimming)**: validates byte alignment
//!   constraints (`dfdl:alignment="2"`, `dfdl:alignmentUnits="bytes"`),
//!   pad-character trimming (`dfdl:textTrimKind="padChar"`), and left-justified
//!   space padding (`dfdl:textPadChar="%SP;"`) on round-trip.
//! - **Section O (Calculated Input Values)**: tests `dfdl:inputValueCalc`
//!   expression evaluation (`{ 200 + 55 }`) with zero physical input bytes
//!   consumed from the bitstream.
//! - **Section P (Assertions & Point-of-Uncertainty Rollback)**: verifies that a
//!   failing `dfdl:assert` on an `<xs:choice>` branch triggers transactional
//!   backtracking and falls back to the subsequent viable branch.
//! - **Section Q (Hidden Groups & Calculated Output)**: exercises
//!   `dfdl:hiddenGroupRef`, `InfosetDocument::strip_hidden()`, and
//!   `dfdl:outputValueCalc` reconstruction when unparsing a public infoset.
//! - **Section R (Hardening & Conformance)**: fuzz/stress checks `XmlReader`,
//!   `SchemaCompiler`, and `ParserEngine` on malformed, truncated, and binary
//!   inputs, verifies delimited-sequence round-tripping, and checks
//!   `ConformanceLevel::Extended`.
//!
//! # Key Invariants
//! - Nillable elements matching `dfdl:nilValue` must materialize as
//!   `ElementState::Nil` and unparse verbatim to the configured nil literal,
//!   whereas non-nil values respect `dfdl:textPadKind` and `dfdl:length`.
//! - Failed `dfdl:assert` expressions inside `<xs:choice>` must restore both
//!   bitstream position and infoset state before trying the next branch.
//! - `InfosetDocument::strip_hidden()` must omit `dfdl:hiddenGroupRef` fields
//!   from the public infoset while `UnparserEngine` still re-synthesizes them
//!   via `dfdl:outputValueCalc`.
//! - Malformed XML, invalid schemas, and truncated or corrupted payloads must
//!   return typed errors rather than panicking.
//!
//! # Normative References
//! - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) — DFDL Infoset model and element states.
//! - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) — `dfdl:assert` statements and discriminator/PoU interaction.
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Syntax and nil representation semantics.
//! - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) — Points of Uncertainty and backtracking.
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Alignment and `dfdl:alignmentUnits`.
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) — Initiators, terminators, and sequence separators.
//! - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) — Text padding and trimming (`dfdl:textTrimKind`, `dfdl:textPadKind`).
//! - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) — Nillable elements (`dfdl:nilKind`, `dfdl:nilValue`).
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) — Hidden groups and `dfdl:hiddenGroupRef`.
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) — Choice groups and branch resolution.
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — Calculated elements (`dfdl:inputValueCalc`, `dfdl:outputValueCalc`).
//! - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) — Conformance levels (`ConformanceLevel::Extended`).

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

    /// Verifies bidirectional parsing and unparsing of a nillable element
    /// configured with `dfdl:nilKind="literalValue"` and `dfdl:nilValue="NULL"`.
    ///
    /// Confirms that a 4-byte explicit-length text field matching `"NULL"`
    /// parses into `ElementState::Nil` rather than failing `xs:int` decoding,
    /// and that unparsing the resulting `Nil` infoset node reproduces the exact
    /// `"NULL"` literal in the output byte stream.
    ///
    /// # Test Steps
    /// 1. Compile a schema declaring a single nillable `xs:int` element `Code`
    ///    with `dfdl:lengthKind="explicit"` and `dfdl:length="4"`.
    /// 2. Parse `b"NULL"` using an MSBF/BigEndian `BitReader` and assert the
    ///    root element state is `ElementState::Nil`.
    /// 3. Unparse the parsed document via `BitWriter` into `VecByteSink` and
    ///    assert the emitted bytes equal `b"NULL"`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049)
    /// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179)
    #[test]
    fn test_section_m_nillable_element_literal_value() {
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_parser::ParserEngine;
use dfdl_unparser::UnparserEngine;
        use dfdl_schema::SchemaCompiler;

        // Arrange: compile an explicit-length nillable text integer schema.
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="text"/>
    <xs:element name="Code" type="xs:int" nillable="true" dfdl:nilKind="literalValue" dfdl:nilValue="NULL" dfdl:lengthKind="explicit" dfdl:length="4"/>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // 1. Stream containing "NULL" -> parsed as Nil state!
        // Wrap the 4-byte nil literal in a bitstream reader (byte/bit order match schema format).
        let data = b"NULL";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Act (parse): nil check runs before xs:int lexical decoding, yielding ElementState::Nil.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        // Assert (parse): root element is named "Code" and occupies the Nil state.
        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.name.local_name, "Code");
        assert_eq!(root.state, dfdl_core::infoset::state::ElementState::Nil);

        // 2. Unparse back to stream -> writes "NULL"
        // Act (unparse): serialize the Nil infoset back through UnparserEngine.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();

        // Assert (unparse): output bytes match the canonical dfdl:nilValue literal.
        assert_eq!(writer.sink().as_slice(), data);
    }

    /// Verifies non-nil parsing and left-justified padded unparsing for a
    /// nillable `xs:int` element.
    ///
    /// When the 4-byte input `"0042"` does not match `dfdl:nilValue="NULL"`,
    /// the parser decodes it as `DfdlValue::Int(42)`. During unparsing,
    /// `dfdl:textPadKind="padChar"` combined with
    /// `dfdl:textNumberJustification="left"` and `dfdl:length="4"` pads the
    /// canonical integer representation `"42"` on the right with default space
    /// characters to emit `b"42  "`.
    ///
    /// # Test Steps
    /// 1. Compile the nillable schema with `dfdl:textPadKind="padChar"` and
    ///    `dfdl:textNumberJustification="left"`.
    /// 2. Parse `b"0042"` and verify `ElementState::Value(DfdlValue::Int(42))`.
    /// 3. Unparse the document and verify the fixed-length 4-byte output is
    ///    padded to `b"42  "`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
    /// - [DFDL 1.0 §13.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570164)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179)
    #[test]
    fn test_section_m_nillable_element_non_nil() {
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_parser::ParserEngine;
use dfdl_unparser::UnparserEngine;        use dfdl_schema::SchemaCompiler;

        // Arrange: schema enables textPadKind="padChar" globally and left justification on Code.
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" textPadKind="padChar"/>
    <xs:element name="Code" type="xs:int" nillable="true" dfdl:nilKind="literalValue" dfdl:nilValue="NULL" dfdl:lengthKind="explicit" dfdl:length="4" dfdl:textNumberJustification="left"/>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // 1. Stream containing "0042" -> parsed as Value(Int(42))
        // Non-nil input bypasses Nil state and enters integer lexical parsing.
        let data = b"0042";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Act & Assert (parse): leading zeros are folded into Int(42).
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.name.local_name, "Code");
        assert_eq!(
            root.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(42))
        );

        // 2. Unparse back to stream -> writes "42  " (padded to explicit length 4)
        // Act (unparse): left justification places "42" at start and pads 2 trailing spaces.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();

        // Assert (unparse): exact 4-byte padded representation.
        assert_eq!(writer.sink().as_slice(), b"42  ");
    }

    /// Verifies byte alignment handling alongside pad-character trimming on
    /// parse and padding on unparse.
    ///
    /// Exercises an explicit 6-byte `xs:int` element `PaddedCode` configured
    /// with `dfdl:alignment="2"`, `dfdl:alignmentUnits="bytes"`,
    /// `dfdl:textTrimKind="padChar"`, `dfdl:textPadChar="%SP;"`, and
    /// `dfdl:textNumberJustification="left"`. At byte offset 0 (already aligned
    /// to a 2-byte boundary), surrounding spaces in `"  99  "` are trimmed to
    /// produce `Int(99)`, and unparsing re-pads `"99"` on the right to 6 bytes.
    ///
    /// # Test Steps
    /// 1. Compile the schema with 2-byte alignment and `%SP;` pad/trim rules.
    /// 2. Parse `b"  99  "` and assert `ElementState::Value(DfdlValue::Int(99))`.
    /// 3. Unparse the document and assert the output matches `b"99    "`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
    #[test]
    fn test_section_n_alignment_and_text_trimming() {
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_parser::ParserEngine;
use dfdl_unparser::UnparserEngine;        use dfdl_schema::SchemaCompiler;

        // Arrange: compile element with 2-byte alignment and space ("%SP;") trim/pad rules.
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" textPadKind="padChar"/>
    <xs:element name="PaddedCode" type="xs:int" dfdl:alignment="2" dfdl:alignmentUnits="bytes" dfdl:lengthKind="explicit" dfdl:length="6" dfdl:textTrimKind="padChar" dfdl:textPadChar="%SP;" dfdl:textNumberJustification="left"/>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // 1. Parse text stream "  99  "
        // Offset 0 satisfies 2-byte alignment; 6 bytes are read and spaces trimmed on both sides.
        let data = b"  99  ";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Act & Assert (parse): verify trimmed integer value 99.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.name.local_name, "PaddedCode");
        assert_eq!(
            root.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(99))
        );

        // 2. Unparse back to stream -> padded to length 6 "99    "
        // Act (unparse): left-justified value "99" is right-padded with 4 spaces to length 6.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();

        // Assert (unparse): confirm exact 6-byte padded output.
        assert_eq!(writer.sink().as_slice(), b"99    ");
    }

    /// Verifies `dfdl:inputValueCalc` evaluation inside a complex sequence
    /// without consuming physical input bytes.
    ///
    /// An element carrying `dfdl:inputValueCalc` derives its infoset value from
    /// an XPath/DFDL expression during parsing and has no physical bitstream
    /// representation. This test confirms that parsing an empty byte slice `b""`
    /// succeeds and materializes `CalculatedCode` with `Int(255)` from
    /// `"{ 200 + 55 }"`.
    ///
    /// # Test Steps
    /// 1. Compile `Container` containing sequence child `CalculatedCode` with
    ///    `dfdl:inputValueCalc="{ 200 + 55 }"`.
    /// 2. Parse an empty 0-byte `SliceByteSource`.
    /// 3. Assert `Container` contains `CalculatedCode` in state
    ///    `ElementState::Value(DfdlValue::Int(255))`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_section_o_input_value_calc_integration() {
        use dfdl_core::io::bitstream::BitReader;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_parser::ParserEngine;        use dfdl_schema::SchemaCompiler;

        // Arrange: compile Container -> sequence -> CalculatedCode with arithmetic expression.
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="text"/>
    <xs:element name="Container">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="CalculatedCode" type="xs:int" dfdl:inputValueCalc="{ 200 + 55 }"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // 1. Parse stream with 0 input bytes -> computed via inputValueCalc "{ 200 + 55 }" -> 255
        // Empty source proves inputValueCalc requires no physical bitstream data.
        let data = b"";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Act: parse the container element and evaluate the child expression.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        // Assert: Container has one child element CalculatedCode == Int(255).
        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.name.local_name, "Container");
        let dfdl_core::infoset::tree::InfosetNode::Element(child) = root.children.first().unwrap();
        assert_eq!(child.name.local_name, "CalculatedCode");
        assert_eq!(
            child.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(255))
        );
    }

    /// Verifies that a failing `dfdl:assert` inside an `<xs:choice>` branch
    /// triggers Point-of-Uncertainty (PoU) rollback and falls back to the next
    /// branch.
    ///
    /// In DFDL, each `<xs:choice>` branch is a Point of Uncertainty unless a
    /// discriminator resolves it. Although `OptA` successfully consumes `"42"`
    /// as a 2-byte `xs:int`, its `dfdl:assert="{ 10 lt 5 }"` evaluates to
    /// `false`, forcing `ParserEngine` to roll back both the bitstream cursor
    /// (back to byte 0) and any speculative infoset nodes before attempting `OptB`.
    ///
    /// # Test Steps
    /// 1. Compile `Payload` containing `<xs:choice>` with `OptA` (guarded by a
    ///    false assertion) and `OptB`.
    /// 2. Parse `b"42"` and confirm `OptA` rolls back cleanly.
    /// 3. Assert the sole materialized child of `Payload` is `OptB` with
    ///    `ElementState::Value(DfdlValue::Int(42))`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083)
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193)
    #[test]
    fn test_section_p_assert_choice_branch_fallback() {
        use dfdl_core::io::bitstream::BitReader;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_parser::ParserEngine;        use dfdl_schema::SchemaCompiler;

        // Arrange: OptA parses 2 digits but always fails its dfdl:assert; OptB is the fallback.
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format representation="text"/>
    <xs:element name="Payload">
        <xs:complexType>
            <xs:choice dfdl:representation="text">
                <xs:element name="OptA" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit" dfdl:assert="{ 10 lt 5 }"/>
                <xs:element name="OptB" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit"/>
            </xs:choice>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // 1. Stream containing "42" -> OptA parses "42" but dfdl:assert { 10 < 5 } fails! Choice rolls back -> OptB parses "42"!
        // Create reader positioned at byte 0 of "42".
        let data = b"42";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Act: choice engine tries OptA, rolls back on assertion failure, then parses OptB.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        // Assert: only OptB remains in the infoset with value Int(42).
        let root = doc.root.as_ref().unwrap();
        let dfdl_core::infoset::tree::InfosetNode::Element(ref child) =
            root.children.first().unwrap();
        assert_eq!(child.name.local_name, "OptB");
        assert_eq!(
            child.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(42))
        );
    }

    /// Verifies parsing, hidden-node stripping, and `dfdl:outputValueCalc`
    /// unparsing for a `dfdl:hiddenGroupRef` sequence.
    ///
    /// Hidden groups model physical wire fields (such as headers, magic tags, or
    /// length prefixes) that must be parsed from and unparsed to the bitstream
    /// without appearing in the public DFDL infoset. Here `Record` embeds the
    /// hidden group `Secret` (containing `Magic` with `dfdl:outputValueCalc="{ 77 }"`)
    /// before visible element `Data`.
    ///
    /// # Test Steps
    /// 1. Compile the schema defining group `Secret` and `Record` referencing it
    ///    via `dfdl:hiddenGroupRef="Secret"`.
    /// 2. Parse `b"7742"` and call `strip_hidden()` to obtain `public_doc`,
    ///    asserting `Record` exposes only `Data == Int(42)`.
    /// 3. Unparse `public_doc` (which lacks `Magic`) and assert `UnparserEngine`
    ///    evaluates `dfdl:outputValueCalc` to reconstruct `b"7742"`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049)
    /// - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180)
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
    #[test]
    fn test_section_q_hidden_group_ref_parsing_and_unparsing() {
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_parser::ParserEngine;
use dfdl_unparser::UnparserEngine;        use dfdl_schema::SchemaCompiler;

        // Arrange: group Secret defines Magic (outputValueCalc=77); Record references it hidden.
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format representation="text"/>
    <xs:group name="Secret">
        <xs:sequence>
            <xs:element name="Magic" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit" dfdl:outputValueCalc="{ 77 }"/>
        </xs:sequence>
    </xs:group>
    <xs:element name="Record">
        <xs:complexType>
            <xs:sequence dfdl:representation="text">
                <xs:sequence dfdl:hiddenGroupRef="Secret" dfdl:representation="text"/>
                <xs:element name="Data" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // 1. Parse bitstream "7742"
        // Parser consumes "77" into the hidden Magic node and "42" into visible Data.
        let data = b"7742";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let full_doc = parser.parse_document().unwrap();

        // 2. Public stripped doc contains ONLY "Data", NOT "Magic"
        // Remove hidden-group descendants to verify the public infoset projection.
        let public_doc = full_doc.strip_hidden();
        let root = public_doc.root.as_ref().unwrap();
        assert_eq!(root.children.len(), 1);
        let dfdl_core::infoset::tree::InfosetNode::Element(ref child) =
            root.children.first().unwrap();
        assert_eq!(child.name.local_name, "Data");
        assert_eq!(
            child.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(42))
        );

        // 3. Unparse public_doc -> outputValueCalc for Magic generates "77" + "42" = b"7742"
        // Act (unparse): unparser synthesizes the missing hidden Magic element from outputValueCalc.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&public_doc).unwrap();

        // Assert: round-tripped bytes match the original 4-byte wire representation.
        let output_bytes = writer.into_sink().into_vec();
        assert_eq!(&output_bytes, b"7742");
    }

    /// Stress-tests XML parsing, schema compilation, delimited bitstream parsing,
    /// round-trip unparsing, and extended conformance profile reporting.
    ///
    /// Guards against panics or silent acceptance across four layers of the
    /// DFDL processor:
    /// 1. `XmlReader` on empty, truncated, and non-UTF-8 byte inputs.
    /// 2. `SchemaCompiler` on non-XML text and an invalid `<xs:element/>` missing
    ///    its required `name` attribute.
    /// 3. `ParserEngine` on truncated (`b"10"`), wrong-separator (`b"10;42"`),
    ///    and binary-garbage payloads against a comma-delimited `Packet` schema,
    ///    followed by a valid `b"10,42"` parse/unparse round-trip.
    /// 4. `FeatureProfile::extended()` alignment with `ConformanceLevel::Extended`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083)
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
    /// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
    #[test]
    fn test_section_r_hardening_and_conformance() {
        use dfdl_parser::ParserEngine;
use dfdl_unparser::UnparserEngine;
        use dfdl_schema::SchemaCompiler;

        // 1. Stress test raw XML parser against invalid/truncated inputs
        // Non-UTF-8 payloads are filtered out via from_utf8; valid UTF-8 fragments must not panic.
        for raw in [
            b"".as_slice(),
            b"<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:element name='A'",
            b"<\x00\xff\xfe random binary garbage >",
        ] {
            if let Ok(xml_str) = core::str::from_utf8(raw) {
                let mut reader = XmlReader::new(xml_str);
                // Drain events until EOF or first XML well-formedness error.
                while let Ok(Some(_)) = reader.next_event() {}
            }
        }

        // 2. Stress test schema compiler against invalid schema strings
        // Both malformed XML and a schema missing element name must return Err.
        let compiler = SchemaCompiler::new();
        for bad_schema in [
            "not xml at all",
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:element/></xs:schema>",
        ] {
            assert!(compiler.compile_str(bad_schema).is_err());
        }

        // 3. Stress test bitstream parser against corrupted payloads across complex schema
        // Compile a comma-separated sequence of two 2-byte ints with an assertion on Tag.
        let schema_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" alignment="1" encoding="ASCII"/>
    <xs:element name="Packet">
        <xs:complexType>
            <xs:sequence dfdl:representation="text" dfdl:separator=",">
                <xs:element name="Tag" type="xs:int" dfdl:representation="text" dfdl:lengthKind="explicit" dfdl:length="2" dfdl:assert="{ 10 gt 5 }"/>
                <xs:element name="Val" type="xs:int" dfdl:representation="text" dfdl:lengthKind="explicit" dfdl:length="2"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
        let schema = compiler.compile_str(schema_xml).unwrap();

        // Truncated, invalid delimiters, binary noise must return Err without panicking
        // Each malformed payload exercises a distinct failure mode (EOF, wrong delimiter, non-ASCII digits).
        for malformed in [
            b"10".as_slice(),
            b"10;42".as_slice(),
            b"\x00\xff\xfe\x12\x34".as_slice(),
        ] {
            let mut reader = BitReader::new(
                SliceByteSource::new(malformed),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut parser = ParserEngine::new(&schema, &mut reader);
            assert!(parser.parse_document().is_err());
        }

        // Valid roundtrip check
        // Parse valid comma-separated input, strip hidden nodes, and unparse back to "10,42".
        let mut reader = BitReader::new(
            SliceByteSource::new(b"10,42"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&schema, &mut reader)
            .parse_document()
            .unwrap()
            .strip_hidden();
        let mut writer = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&schema, &mut writer)
            .unparse_document(&doc)
            .unwrap();
        assert_eq!(writer.into_sink().into_vec(), b"10,42");

        // 4. Conformance baseline feature profile check
        // Confirm the extended feature profile reports Extended conformance level.
        assert_eq!(
            dfdl_core::spec::FeatureProfile::extended().level,
            dfdl_core::spec::ConformanceLevel::Extended
        );
    }

