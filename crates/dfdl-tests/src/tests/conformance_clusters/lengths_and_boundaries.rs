//! Conformance cluster and regression tests for lengths, region boundaries, occurrences,
//! variable scope preservation, and static/runtime validation controls.
//!
//! # Architecture Role
//! This module lives under `conformance_clusters` in `dfdl-tests` and exercises the
//! compiler (`SchemaCompiler`), parser (`ParserEngine`), and unparser (`UnparserEngine`)
//! directly over targeted inline XSD+DFDL schemas and byte/infoset fixtures. Unlike
//! suite-based TDML runners, these tests isolate individual specification invariants
//! discovered during conformance audits (Issues F2–F8 and Part I/II compliance reviews).
//!
//! # Key Invariants
//! - `dfdl:choiceLength` is always denominated in bytes regardless of `dfdl:lengthUnits`
//!   (Issue F8), and explicit-length choices require full `ChoiceUnused` padding bytes on parse
//!   (Issue F3).
//! - `dfdl:occursCountKind="parsed"` treats `minOccurs` as a validation-only constraint
//!   enforced under `ValidationMode::Limited` rather than a parse failure (Issue F7).
//! - Variable mutations via `dfdl:setVariable` inside `dfdl:lengthKind="prefixed"` complex
//!   elements propagate back to the parent unparser for downstream `dfdl:outputValueCalc`
//!   evaluation (Issue F6).
//! - `dfdl:lengthKind="pattern"` lookahead scales past 4,096 bytes without silent truncation
//!   or leaking unmatched suffixes into subsequent sequence fields (Issue F5).
//! - `dfdl:lengthUnits="characters"` on complex elements counts decoded Unicode scalar
//!   characters in UTF-8 rather than raw byte counts (Issue F4).
//! - Complex elements with `dfdl:lengthKind="explicit"` pad `ContentUnused` with `dfdl:fillByte`
//!   on unparse when underfilled and fail on overflow (Issue F2).
//! - Statically determinable Schema Definition Errors (bit-width overflow, zoned float,
//!   malformed assert expressions) fail at compile time, while XSD facets respect `ValidationMode`.
//!
//! # Test Catalog
//! - `test_f8_choice_length_independent_of_length_units`: `dfdl:choiceLength` byte units vs bit `lengthUnits` (F8).
//! - `parsed_occurrence_minimum_is_validation_only`: `minOccurs` ignored on parse under `ValidationMode::Off` (F7).
//! - `parsed_occurrence_minimum_reports_validation_error`: `minOccurs` enforced under `ValidationMode::Limited` (F7).
//! - `prefixed_complex_unparse_must_preserve_set_variable`: `dfdl:setVariable` propagation across prefixed buffering (F6).
//! - `pattern_length_must_not_truncate_at_4096`: pattern match beyond 4 KiB window boundary (F5).
//! - `pattern_window_must_not_silently_reassign_data_to_next_field`: pattern/delimited sibling isolation past 4 KiB (F5).
//! - `complex_utf8_character_length_must_count_characters`: UTF-8 scalar count on complex element (F4).
//! - `complex_utf8_must_not_silently_reassign_a_character_to_next_field`: UTF-8 complex/delimited boundary split (F4).
//! - `choice_unused_region_must_not_hide_truncated_input`: `ChoiceUnused` truncation failure vs padded parse (F3).
//! - `complex_explicit_length_must_fill_unused_region`: `ContentUnused` `fillByte` padding on unparse (F2).
//! - `complex_explicit_length_must_reject_overflow`: explicit complex overflow error on unparse (F2).
//! - `test_compliance_review_part1_part2_fixes`: compile-time SDEs and runtime `ValidationMode` facet checks.
//!
//! # Execution Notes
//! - All schemas pin `alignment="1"` and explicit `byteOrder`/`encoding` so implicit alignment
//!   skipping never masks length-region arithmetic.
//! - Direct `BitReader`/`BitWriter` tests use `BitOrder::MostSignificantBitFirst` and
//!   `ByteOrder::BigEndian` over in-memory `SliceByteSource` and `VecByteSink` adapters.
//!
//! # Normative References
//! - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045)
//! - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125)
//! - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130)
//! - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
//! - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
//! - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154)
//! - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155)
//! - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
//! - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
//! - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196)
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)

use super::*;

    /// Regression test for Issue F8: `dfdl:choiceLength` is always measured in bytes
    /// independent of the enclosing `dfdl:lengthUnits`.
    ///
    /// Even when `dfdl:lengthUnits="bits"` is active on the format (so `Branch16` uses
    /// `dfdl:length="16"` bits and `Branch8` uses `dfdl:length="8"` bits), `dfdl:choiceLength="2"`
    /// on `<xs:choice>` specifies a 2-byte (16-bit) choice region rather than a 2-bit region.
    ///
    /// # Regression Background
    /// Before the Issue F8 fix, `dfdl:choiceLength` scaled with the inherited `dfdl:lengthUnits`
    /// property, turning `dfdl:choiceLength="2"` under `lengthUnits="bits"` into a 2-bit cap that
    /// rejected 16-bit (`Branch16`) and 8-bit (`Branch8`) choice alternatives.
    ///
    /// # Schema Structure
    /// - Format defaults: `representation="binary"`, `lengthUnits="bits"`, `alignment="1"`, `alignmentUnits="bits"`.
    /// - `<xs:choice>` sets `dfdl:choiceLengthKind="explicit"` and `dfdl:choiceLength="2"` (2 bytes = 16 bits).
    /// - `Branch16` (`xs:unsignedShort`, 16 bits) precedes `Branch8` (`xs:unsignedByte`, 8 bits).
    ///
    /// # Verification
    /// - Parses `[0x12, 0x34]` (2 bytes / 16 bits) into `Branch16` with value
    ///   `DfdlValue::UnsignedShort(0x1234)`.
    /// - Unparses the resulting infoset back to bytes and verifies exact `[0x12, 0x34]` output.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196)
    /// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157)
    #[test]
    fn test_f8_choice_length_independent_of_length_units() {
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::{ParserEngine, UnparserEngine};        use dfdl_schema::SchemaCompiler;

        // Compile a schema with bit-addressed elements inside a 2-byte explicit choice.
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" representation="binary" lengthUnits="bits" alignment="1" alignmentUnits="bits"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:choice dfdl:choiceLengthKind="explicit" dfdl:choiceLength="2">
                <xs:element name="Branch16" type="xs:unsignedShort" dfdl:lengthKind="explicit" dfdl:length="16"/>
                <xs:element name="Branch8" type="xs:unsignedByte" dfdl:lengthKind="explicit" dfdl:length="8"/>
            </xs:choice>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Compile the schema and confirm no static unit mismatch SDE is emitted.
        let schema = compiler
            .compile_str(xml)
            .expect("Compile schema with choiceLength=2 and lengthUnits=bits");

        // 1. Arrange a 2-byte (16-bit) binary stream representing Branch16 (0x1234).
        // Wrap the byte slice in a non-owning source and MSB-first big-endian BitReader.
        let data = [0x12, 0x34];
        let src = SliceByteSource::new(&data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Parse the document; choiceLength=2 must allow all 16 bits of Branch16 to be read.
        // Without the byte-unit rule, speculative parsing of Branch16 would hit a 2-bit boundary error.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser
            .parse_document()
            .expect("Parse 16-bit branch inside 2-byte choice must succeed");

        // Inspect the root element's first child in the infoset tree.
        // Assert that the first branch matched and produced UnsignedShort(0x1234).
        let root = doc.root.as_ref().unwrap();
        // Destructure the first child node as an Element to inspect its QName and typed value.
        let dfdl_core::infoset::tree::InfosetNode::Element(ref child) =
            root.children.first().unwrap();
        assert_eq!(child.name.local_name, "Branch16");
        // Verify the 16-bit big-endian value 0x1234 was decoded without truncation.
        assert_eq!(
            child.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::UnsignedShort(0x1234))
        );

        // 2. Unparse the parsed infoset back to a big-endian MSB-first bitstream.
        // VecByteSink collects emitted bytes without preallocating a fixed buffer.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        // Assert round-trip unparsing preserves the exact 2-byte input payload (no spurious truncation or padding).
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser
            .unparse_document(&doc)
            .expect("Unparse 16-bit branch inside 2-byte choice must succeed");
        assert_eq!(writer.sink().as_slice(), &data);
    }

    /// Reproduction test 1 for Issue F7: speculative parsing under `dfdl:occursCountKind="parsed"`
    /// does not enforce `minOccurs` as a parse error when validation is disabled.
    ///
    /// Per DFDL 1.0 §16.1.4, when `dfdl:occursCountKind="parsed"`, occurrences are parsed
    /// speculatively until a branch fails or EOF is reached. Having fewer occurrences than
    /// `minOccurs` (`1 < 2`) is strictly a validation error, not a processing/parse error.
    ///
    /// # Regression Background
    /// Treating `minOccurs` as a hard parse boundary causes the parser to roll back or raise
    /// a processing error even when validation is disabled, breaking DFDL processors that rely
    /// on speculative parsing and separate post-parse validation diagnostics.
    ///
    /// # Schema Structure
    /// - Format defaults: `representation="binary"`, `byteOrder="bigEndian"`, `lengthUnits="bytes"`.
    /// - Sequence element `Item`: `xs:unsignedByte` (`length="1"` byte), `minOccurs="2"`,
    ///   `maxOccurs="3"`, and `dfdl:occursCountKind="parsed"`.
    ///
    /// # Verification
    /// - Compiles an array `Item` with `minOccurs="2"`, `maxOccurs="3"`, and
    ///   `dfdl:occursCountKind="parsed"`.
    /// - Parses a 1-byte stream (`[0x42]`) under `ValidationMode::Off` and verifies that
    ///   parsing succeeds with a single `Item` infoset element (`UnsignedByte(0x42)`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
    #[test]
    fn parsed_occurrence_minimum_is_validation_only() {
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::BitReader;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::{ParserEngine, ValidationMode};        use dfdl_schema::SchemaCompiler;

        // Compile schema with parsed array minOccurs=2, maxOccurs=3, 1 byte per element.
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" representation="binary" lengthUnits="bytes" alignment="1" alignmentUnits="bytes"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="Item" type="xs:unsignedByte" minOccurs="2" maxOccurs="3"
                            dfdl:occursCountKind="parsed" dfdl:lengthKind="explicit" dfdl:length="1"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Compile the schema; minOccurs=2 maxOccurs=3 is valid with occursCountKind="parsed".
        let schema = compiler
            .compile_str(xml)
            .expect("Compile schema with parsed array minOccurs=2 maxOccurs=3");

        // Arrange input containing only 1 occurrence (1 byte = 0x42), below minOccurs=2.
        // The second speculative attempt for Item will encounter EOF and backtrack cleanly.
        let data = [0x42];
        let src = SliceByteSource::new(&data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Disable validation so minimum occurrence checks are suppressed.
        // Only structural/processing errors can fail parsing under ValidationMode::Off.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        parser.set_validation_mode(ValidationMode::Off);

        // Parse must succeed and yield the single parsed element.
        let doc = parser
            .parse_document()
            .expect("Parsing must succeed without validation errors when validation is Off");

        // Verify Root contains 1 child Item with value 0x42 and no missing-occurrence error.
        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.children.len(), 1);
        // Extract the single Item element and verify its parsed unsigned byte payload.
        let dfdl_core::infoset::tree::InfosetNode::Element(ref child) = root.children[0];
        assert_eq!(child.name.local_name, "Item");
        // Confirm value 0x42 was stored intact in ElementState::Value.
        assert_eq!(
            child.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::UnsignedByte(0x42))
        );
    }

    /// Reproduction test 2 for Issue F7: when validation is enabled, fewer parsed occurrences
    /// than `minOccurs` reports `DFDLErrorKind::Validation`.
    ///
    /// Uses the same `dfdl:occursCountKind="parsed"` array (`minOccurs="2"`, `maxOccurs="3"`)
    /// and 1-byte input as `parsed_occurrence_minimum_is_validation_only`, but enables
    /// `ValidationMode::Limited` on `ParserEngine`.
    ///
    /// # Regression Background
    /// Ensures `minOccurs` enforcement is not accidentally dropped when separating speculative
    /// parsing from validation: `ValidationMode::Limited` must still check array cardinality
    /// after speculative parsing terminates at EOF.
    ///
    /// # Schema Structure
    /// - Identical to `parsed_occurrence_minimum_is_validation_only`, pairing
    ///   `dfdl:occursCountKind="parsed"` with `minOccurs="2"` and `maxOccurs="3"`.
    /// - Differing runtime setting: `ParserEngine::set_validation_mode(ValidationMode::Limited)`.
    ///
    /// # Verification
    /// - Parses `[0x42]` (1 occurrence) with `ValidationMode::Limited`.
    /// - Asserts parsing fails with `DFDLErrorKind::Validation` and diagnostic text
    ///   `"occurs 1 times, less than minOccurs 2"`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
    /// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045)
    #[test]
    fn parsed_occurrence_minimum_reports_validation_error() {
        use dfdl_core::error::DFDLErrorKind;
        use dfdl_core::io::bitstream::BitReader;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::{ParserEngine, ValidationMode};        use dfdl_schema::SchemaCompiler;

        // Compile schema with parsed array minOccurs=2, maxOccurs=3, 1 byte per element.
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" representation="binary" lengthUnits="bytes" alignment="1" alignmentUnits="bytes"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="Item" type="xs:unsignedByte" minOccurs="2" maxOccurs="3"
                            dfdl:occursCountKind="parsed" dfdl:lengthKind="explicit" dfdl:length="1"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Compile the schema; occurrences are 1-byte unsigned bytes in big-endian binary form.
        let schema = compiler
            .compile_str(xml)
            .expect("Compile schema with parsed array minOccurs=2 maxOccurs=3");

        // Arrange input with only 1 occurrence (1 byte = 0x42), violating minOccurs=2.
        // Speculative parsing stops after reading 1 byte because the second attempt hits EOF.
        let data = [0x42];
        let src = SliceByteSource::new(&data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Enable limited validation so minOccurs is enforced after parsing completes.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        parser.set_validation_mode(ValidationMode::Limited);

        // Expect parse_document() to reject the under-populated array with a validation error
        // rather than a generic parse/EOF error.
        let err = parser
            .parse_document()
            .expect_err("Parsing must fail with validation error when validation is enabled");

        // Verify error kind (Validation, not Parse) and exact occurrence-count diagnostic message.
        assert_eq!(err.kind, DFDLErrorKind::Validation);
        // Check that the diagnostic explicitly compares the observed count (1) against minOccurs (2).
        assert!(
            err.message
                .as_str()
                .contains("occurs 1 times, less than minOccurs 2"),
            "Unexpected error message: {}",
            err.message
        );
    }

    /// Reproduction test for Issue F6: `<dfdl:setVariable>` mutations inside a
    /// `dfdl:lengthKind="prefixed"` complex element must survive unparse buffering and
    /// propagate back to the parent `UnparserEngine`.
    ///
    /// Unparsing a prefixed complex element (`PrefixComp`) requires buffering its serialized
    /// children to determine the byte count for `ex:prefixShort` before emitting the prefix.
    /// If the inner unparser context clones variable state without merging mutations back,
    /// `<dfdl:setVariable ref="ex:v">{ 7 }</dfdl:setVariable>` on `Sub` is lost and the
    /// subsequent element `Follow` (`dfdl:outputValueCalc="{ xs:string($ex:v) }"`) would
    /// emit the default `"0"` (`0x30`) instead of `"7"` (`0x37`).
    ///
    /// # Schema Structure
    /// - Variable `ex:v` (`xs:int`, `defaultValue="0"`) declared in `http://example.com`.
    /// - `ex:prefixShort`: 2-byte big-endian binary `xs:unsignedShort`.
    /// - `PrefixComp`: complex element with `dfdl:lengthKind="prefixed"`, wrapping `Sub`
    ///   (1-byte UTF-8 string) with `<dfdl:setVariable ref="ex:v">{ 7 }</dfdl:setVariable>`.
    /// - `Follow`: 1-byte UTF-8 string with `dfdl:outputValueCalc="{ xs:string($ex:v) }"`.
    ///
    /// # Verification
    /// - Builds an infoset containing `<Root><PrefixComp><Sub>A</Sub></PrefixComp></Root>`.
    /// - Unparses via `UnparserEngine` and verifies the exact byte stream
    ///   `[0x00, 0x01, 0x41, 0x37]` (2-byte length `1`, `'A'`, and `'7'`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155)
    /// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn prefixed_complex_unparse_must_preserve_set_variable() {
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::BitWriter;
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::UnparserEngine;        use dfdl_schema::SchemaCompiler;

        // Compile schema defining variable ex:v=0, prefixed complex PrefixComp, and OVC Follow.
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.dfdl.org/7793"
           xmlns:ex="http://example.com"
           targetNamespace="http://example.com">
    <dfdl:format byteOrder="bigEndian" representation="binary" lengthUnits="bytes"
                 alignment="1" alignmentUnits="bytes" encoding="UTF-8"/>
    <dfdl:defineVariable name="v" type="xs:int" defaultValue="0"/>

    <xs:simpleType name="prefixShort" dfdl:representation="binary" dfdl:lengthKind="explicit" dfdl:length="2">
        <xs:restriction base="xs:unsignedShort"/>
    </xs:simpleType>

    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="PrefixComp" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="ex:prefixShort">
                    <xs:complexType>
                        <xs:sequence>
                            <xs:element name="Sub" type="xs:string" dfdl:representation="text"
                                        dfdl:lengthKind="explicit" dfdl:length="1">
                                <xs:annotation>
                                    <xs:appinfo source="http://www.ogf.org/dfdl/">
                                        <dfdl:setVariable ref="ex:v">{ 7 }</dfdl:setVariable>
                                    </xs:appinfo>
                                </xs:annotation>
                            </xs:element>
                        </xs:sequence>
                    </xs:complexType>
                </xs:element>
                <xs:element name="Follow" type="xs:string" dfdl:representation="text"
                            dfdl:lengthKind="explicit" dfdl:length="1"
                            dfdl:outputValueCalc="{ xs:string($ex:v) }"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Compile schema and resolve QNames/variable references across the targetNamespace.
        let schema = compiler
            .compile_str(xml)
            .expect("Compile schema with prefixed complex and setVariable");

        // Construct infoset:
        // <Root>
        //   <PrefixComp>
        //     <Sub>A</Sub>
        //   </PrefixComp>
        // </Root>
        // (Follow is computed by outputValueCalc)
        use dfdl_core::infoset::events::InfosetEvent;
        use dfdl_core::infoset::tree::InfosetBuilder;
        use dfdl_core::types::QName;

        // Root is globally declared in targetNamespace; local children are unqualified.
        let qn_root = QName::with_namespace("http://example.com", "Root", Some("ex"));
        let qn_prefix_comp = QName::local("PrefixComp");
        let qn_sub = QName::local("Sub");

        // Emit infoset events omitting Follow (synthesized via outputValueCalc during unparse).
        // StartDocument/EndDocument bracket the element tree so InfosetBuilder validates nesting.
        let mut builder = InfosetBuilder::with_limits(dfdl_core::limits::ResourceLimits::default());
        // Open document scope before pushing the root element.
        builder.push_event(InfosetEvent::StartDocument).unwrap();
        // Open namespace-qualified Root element (<ex:Root>).
        builder
            .push_event(InfosetEvent::StartElement {
                name: qn_root.clone(),
                is_nil: false,
            })
            .unwrap();
        // Open local complex element PrefixComp (prefixed by 2-byte prefixShort).
        builder
            .push_event(InfosetEvent::StartElement {
                name: qn_prefix_comp.clone(),
                is_nil: false,
            })
            .unwrap();
        // Sub's value 'A' (0x41) accounts for the 1-byte payload measured by prefixShort.
        builder
            .push_event(InfosetEvent::SimpleValue {
                name: qn_sub,
                value: DfdlValue::String("A".to_string()),
            })
            .unwrap();
        // Close PrefixComp and Root before finalizing the InfosetDocument.
        builder
            .push_event(InfosetEvent::EndElement {
                name: qn_prefix_comp,
            })
            .unwrap();
        builder
            .push_event(InfosetEvent::EndElement { name: qn_root })
            .unwrap();
        // Finalize event stream and materialize the immutable InfosetDocument.
        builder.push_event(InfosetEvent::EndDocument).unwrap();

        let doc = builder.build().expect("Build infoset");

        // Set up MSB-first big-endian BitWriter backed by an in-memory byte vector.
        // Big-endian ordering encodes prefixShort(1) as [0x00, 0x01] rather than [0x01, 0x00].
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        // Execute unparsing:
        // 1. PrefixComp unparses Sub into a length-measuring buffer; Sub sets $ex:v = 7.
        // 2. PrefixComp writes prefixShort(1) = [0x00, 0x01] followed by Sub = [0x41].
        // 3. Follow evaluates { xs:string($ex:v) } and writes '7' = [0x37].
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser
            .unparse_document(&doc)
            .expect("Unparse document with prefixed complex and outputValueCalc");

        // Expected output: 00 01 (length=1 for PrefixComp) | 41 ('A' for Sub) | 37 ('7' for Follow from $ex:v)
        // Byte 3 being 0x37 ('7') instead of 0x30 ('0') proves setVariable survived PrefixComp's scope.
        let expected = [0x00, 0x01, 0x41, 0x37];
        assert_eq!(writer.sink().as_slice(), &expected);
    }

    /// Reproduction test 1 for Issue F5: `dfdl:lengthKind="pattern"` must not silently
    /// truncate pattern matching at a 4,096-byte (32,768-bit) buffer boundary.
    ///
    /// Regex lookahead windows in stream-based parsers often read in 4 KiB chunks. When
    /// `dfdl:lengthPattern="A+"` matches 5,000 consecutive `'A'` bytes, the engine must
    /// expand its lookahead window until the match terminates rather than capping at 4,096
    /// bytes and leaving 904 trailing bytes unconsumed at root completion.
    ///
    /// # Regression Background
    /// A fixed 4,096-byte (32,768-bit) regex scan cap causes `A+` to stop at index 4,096,
    /// leaving 904 `'A'` bytes unread in the stream and triggering a root trailing-data error.
    ///
    /// # Schema Structure
    /// - Format defaults: `representation="text"`, `encoding="UTF-8"`, `lengthUnits="bytes"`,
    ///   `alignment="1"`, `alignmentUnits="bytes"`.
    /// - Root element `<Root>` (`xs:string`) uses `dfdl:lengthKind="pattern"` and
    ///   `dfdl:lengthPattern="A+"`.
    ///
    /// # Verification
    /// - Compiles a UTF-8 text schema for `<Root>` with `dfdl:lengthKind="pattern"` and
    ///   `dfdl:lengthPattern="A+"`.
    /// - Parses 5,000 `'A'` bytes and asserts `Root` has `DfdlValue::String` length 5,000
    ///   with all characters equal to `'A'`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154)
    #[test]
    fn pattern_length_must_not_truncate_at_4096() {
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::BitReader;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::ParserEngine;        use dfdl_schema::SchemaCompiler;

        // Compile schema with a single pattern-lengthed root string element ("A+").
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" representation="text" lengthUnits="bytes"
                 alignment="1" alignmentUnits="bytes" encoding="UTF-8"/>
    <xs:element name="Root" type="xs:string" dfdl:lengthKind="pattern" dfdl:lengthPattern="A+"/>
</xs:schema>"#;

        // Compile schema with UTF-8 encoding and greedy pattern A+.
        let schema = compiler
            .compile_str(xml)
            .expect("Compile schema with lengthKind=pattern A+");

        // Arrange 5,000 'A' bytes (904 bytes past a 4,096-byte window boundary).
        // Wrap in SliceByteSource and BitReader so the parser performs incremental lookahead.
        let input_data = vec![b'A'; 5000];
        let src = SliceByteSource::new(&input_data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Parse the entire stream; no trailing bytes should remain unconsumed.
        // If pattern matching capped at 4,096 bytes, 904 bytes (7,232 bits) would remain at EOF check.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().expect(
            "Parsing 5,000 'A's with lengthPattern=A+ must not fail or leave trailing data",
        );

        // Assert Root captured all 5,000 'A' characters without truncation.
        let root = doc.root.as_ref().unwrap();
        if let dfdl_core::infoset::state::ElementState::Value(DfdlValue::String(ref s)) = root.state
        {
            // Verify exact 5,000-byte length (not 4,096) and uniform 'A' content.
            assert_eq!(s.len(), 5000);
            assert!(s.chars().all(|c| c == 'A'));
        } else {
            // Fail explicitly if Root ended up nilled or without a string value.
            panic!("Expected Value(String) state for Root element");
        }
    }

    /// Reproduction test 2 for Issue F5: a `dfdl:lengthKind="pattern"` field exceeding 4,096
    /// bytes must not leak unmatched suffix bytes into a subsequent `delimited` sibling.
    ///
    /// In a sequence `(Field1 [pattern "A+"], Field2 [delimited])` fed 5,000 `'A'`s followed
    /// by `"END"`, capping `Field1` at 4,096 bytes would silently shift the remaining 904 `'A'`s
    /// into `Field2` (`"AAA...END"`) with no parse failure. This test asserts exact boundary
    /// isolation between `Field1` and `Field2`.
    ///
    /// # Edge Case Covered
    /// Unlike a single-element root test (which catches trailing data at EOF), placing an
    /// unbounded `delimited` field immediately after `Field1` masks truncation bugs as silent
    /// data corruption unless both `Field1` and `Field2` contents are checked explicitly.
    ///
    /// # Schema Structure
    /// - Sequence inside `<Root>` containing two `xs:string` elements:
    ///   - `Field1`: `dfdl:lengthKind="pattern"` with `dfdl:lengthPattern="A+"`.
    ///   - `Field2`: `dfdl:lengthKind="delimited"` (consumes to EOF since no terminator is set).
    ///
    /// # Verification
    /// - Parses `b"A"*5000 + b"END"`.
    /// - Asserts `Field1` has length 5,000 (all `'A'`) and `Field2` equals `"END"`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    #[test]
    fn pattern_window_must_not_silently_reassign_data_to_next_field() {
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::BitReader;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::ParserEngine;        use dfdl_schema::SchemaCompiler;

        // Compile a sequence with pattern-lengthed Field1 followed by delimited Field2.
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" representation="text" lengthUnits="bytes"
                 alignment="1" alignmentUnits="bytes" encoding="UTF-8"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="Field1" type="xs:string" dfdl:lengthKind="pattern" dfdl:lengthPattern="A+"/>
                <xs:element name="Field2" type="xs:string" dfdl:lengthKind="delimited"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Compile the two-field sequence schema.
        let schema = compiler
            .compile_str(xml)
            .expect("Compile schema with Field1 (pattern A+) and Field2 (delimited)");

        // Arrange 5,000 'A' characters followed immediately by "END" (5,003 bytes total).
        // No separator or delimiter separates Field1 and Field2; only pattern termination splits them.
        let mut input_data = vec![b'A'; 5000];
        input_data.extend_from_slice(b"END");

        let src = SliceByteSource::new(&input_data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Parse the sequence from the start of the stream.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser
            .parse_document()
            .expect("Parsing sequence with Field1 (pattern) and Field2 (delimited) must succeed");

        // Verify both children are present under Root in declaration order.
        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.children.len(), 2);

        // Assert Field1 consumed all 5,000 'A' bytes without truncating at 4,096.
        let dfdl_core::infoset::tree::InfosetNode::Element(ref f1) = root.children[0];
        assert_eq!(f1.name.local_name, "Field1");
        if let dfdl_core::infoset::state::ElementState::Value(DfdlValue::String(ref s1)) = f1.state
        {
            // Length 5,000 confirms regex lookahead expanded past the 4 KiB threshold.
            assert_eq!(
                s1.len(),
                5000,
                "Field1 must consume all 5000 'A' characters"
            );
            assert!(s1.chars().all(|c| c == 'A'));
        } else {
            // Unexpected infoset state means Field1 failed to bind as a string value.
            panic!("Expected Value(String) state for Field1");
        }

        // Assert Field2 received strictly "END" with zero 'A' characters leaked from Field1.
        let dfdl_core::infoset::tree::InfosetNode::Element(ref f2) = root.children[1];
        assert_eq!(f2.name.local_name, "Field2");
        if let dfdl_core::infoset::state::ElementState::Value(DfdlValue::String(ref s2)) = f2.state
        {
            // Any 'A' prefix here would indicate premature pattern termination in Field1.
            assert_eq!(
                s2, "END",
                "Field2 must only contain 'END', not stolen 'A' characters"
            );
        } else {
            // Unexpected infoset state means Field2 failed to bind as a string value.
            panic!("Expected Value(String) state for Field2");
        }
    }

    /// Reproduction test 1 for Issue F4: complex elements with `dfdl:lengthUnits="characters"`
    /// must count decoded UTF-8 characters rather than raw bytes.
    ///
    /// In UTF-8, `"éA"` occupies 3 bytes (`[0xC3, 0xA9, 0x41]`) while representing 2 characters
    /// (`'é'` and `'A'`). When complex element `p` specifies `dfdl:lengthKind="explicit"`,
    /// `dfdl:length="2"`, `dfdl:lengthUnits="characters"`, its content region must span all 3
    /// bytes so child element `s` (also 2 characters) decodes `"éA"` in full.
    ///
    /// # Regression Background
    /// While simple `xs:string` elements decoded `dfdl:lengthUnits="characters"` via character
    /// decoders, complex elements previously multiplied `length` by a fixed 1-byte-per-character
    /// assumption, bounding `p` to 2 bytes (`[0xC3, 0xA9]` = `"é"`) and starving child `s` of `'A'`.
    ///
    /// # Schema Structure
    /// - Format defaults: `representation="text"`, `encoding="UTF-8"`, `lengthUnits="characters"`.
    /// - Complex element `p` (`dfdl:lengthKind="explicit"`, `dfdl:length="2"`,
    ///   `dfdl:lengthUnits="characters"`) wraps simple element `s` (`xs:string`, same 2-character bound).
    ///
    /// # Verification
    /// - Parses UTF-8 bytes of `"éA"` and asserts child `p/s` yields `"éA"`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157)
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
    #[test]
    fn complex_utf8_character_length_must_count_characters() {
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::BitReader;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::ParserEngine;        use dfdl_schema::SchemaCompiler;

        // Compile schema where complex parent p and child s both specify explicit length=2 characters.
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" representation="text" lengthUnits="characters"
                 alignment="1" alignmentUnits="bytes" encoding="UTF-8"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="p" dfdl:lengthKind="explicit" dfdl:length="2" dfdl:lengthUnits="characters">
                    <xs:complexType>
                        <xs:sequence>
                            <xs:element name="s" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="2" dfdl:lengthUnits="characters"/>
                        </xs:sequence>
                    </xs:complexType>
                </xs:element>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Compile schema with UTF-8 encoding and character-unit explicit lengths on both p and s.
        let schema = compiler
            .compile_str(xml)
            .expect("Compile schema with complex parent of length 2 characters in UTF-8");

        // Arrange UTF-8 input "éA" = [0xC3, 0xA9, 0x41] (3 bytes, 2 characters).
        // Note: 'é' (U+00E9) requires 2 UTF-8 bytes, while 'A' (U+0041) requires 1 byte.
        let input_data = "éA".as_bytes();
        let src = SliceByteSource::new(input_data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Parse document; complex parent p must allocate 3 bytes for 2 UTF-8 characters.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser
            .parse_document()
            .expect("Parsing 'éA' into complex parent of length 2 characters must succeed");

        // Verify Root -> p -> s hierarchy exists with expected child counts.
        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.children.len(), 1);

        let dfdl_core::infoset::tree::InfosetNode::Element(ref p) = root.children[0];
        assert_eq!(p.name.local_name, "p");
        assert_eq!(p.children.len(), 1);

        // Assert child s decoded both characters ("éA") from within p's 3-byte content window.
        let dfdl_core::infoset::tree::InfosetNode::Element(ref s) = p.children[0];
        assert_eq!(s.name.local_name, "s");
        if let dfdl_core::infoset::state::ElementState::Value(DfdlValue::String(ref val)) = s.state
        {
            // Confirm UTF-8 decoding preserved the 2-byte 'é' scalar and trailing 'A'.
            assert_eq!(val, "éA", "Child element 's' must receive 'éA'");
        } else {
            // Fail if s was not populated with a decoded string value.
            panic!("Expected Value(String) state for element 's'");
        }
    }

    /// Reproduction test 2 for Issue F4: a complex element with `dfdl:lengthUnits="characters"`
    /// in UTF-8 must delimit its children strictly on character boundaries without leaking a
    /// character to the following sibling element.
    ///
    /// Here `p` (`length="2"`, `lengthUnits="characters"`) wraps a `delimited` child `s` and is
    /// followed by a `delimited` sibling `tail`. Because `s` has no explicit length, the end
    /// of `p`'s 2-character bounding box solely defines where `s` ends (`"éA"`, 3 bytes) and
    /// `tail` begins (`"Z"`, 1 byte). Miscounting `p` as 2 raw bytes would split `"éAZ"` into
    /// `p/s="é"` and `tail="AZ"`.
    ///
    /// # Edge Case Covered
    /// Because both `s` and `tail` use `lengthKind="delimited"` with no explicit delimiter,
    /// any off-by-one byte miscalculation on `p` silently shifts `'A'` from `p/s` into `tail`
    /// without raising an EOF or parse error.
    ///
    /// # Schema Structure
    /// - Sequence inside `<Root>` containing:
    ///   - `p`: complex element with `dfdl:lengthKind="explicit"`, `dfdl:length="2"`,
    ///     `dfdl:lengthUnits="characters"`, containing delimited `s` (`xs:string`).
    ///   - `tail`: sibling `xs:string` with `dfdl:lengthKind="delimited"`.
    ///
    /// # Verification
    /// - Parses UTF-8 `"éAZ"` (`[0xC3, 0xA9, 0x41, 0x5A]`).
    /// - Asserts `p/s` equals `"éA"` and `tail` equals `"Z"`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
    #[test]
    fn complex_utf8_must_not_silently_reassign_a_character_to_next_field() {
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::BitReader;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::ParserEngine;        use dfdl_schema::SchemaCompiler;

        // Compile sequence with 2-character complex parent p (containing delimited s) and delimited tail.
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" representation="text" lengthUnits="characters"
                 alignment="1" alignmentUnits="bytes" encoding="UTF-8"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="p" dfdl:lengthKind="explicit" dfdl:length="2" dfdl:lengthUnits="characters">
                    <xs:complexType>
                        <xs:sequence>
                            <xs:element name="s" type="xs:string" dfdl:lengthKind="delimited"/>
                        </xs:sequence>
                    </xs:complexType>
                </xs:element>
                <xs:element name="tail" type="xs:string" dfdl:lengthKind="delimited"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Compile sequence where complex parent p bounds delimited child s before sibling tail.
        let schema = compiler
            .compile_str(xml)
            .expect("Compile schema with complex p (length 2 chars) followed by tail");

        // "éAZ" in UTF-8 is [0xC3, 0xA9, 0x41, 0x5A] (4 bytes)
        // With length=2 characters:
        // p consumes 2 characters: 'é' (2 bytes) + 'A' (1 byte) = 3 bytes
        // tail consumes the remaining byte: 'Z'
        let input_data = "éAZ".as_bytes();
        let src = SliceByteSource::new(input_data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Parse document across the 4-byte UTF-8 sequence; p must advance bitstream by 24 bits (3 bytes).
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser
            .parse_document()
            .expect("Parsing 'éAZ' into sequence (p[2 chars], tail) must succeed");

        // Verify Root produced both p and tail children.
        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.children.len(), 2);

        // Assert p/s captured both UTF-8 characters 'é' and 'A' (3 bytes total).
        let dfdl_core::infoset::tree::InfosetNode::Element(ref p) = root.children[0];
        assert_eq!(p.name.local_name, "p");
        assert_eq!(p.children.len(), 1);

        // Inspect p's inner child s, whose delimited scope ends at p's 2-character boundary.
        let dfdl_core::infoset::tree::InfosetNode::Element(ref s) = p.children[0];
        assert_eq!(s.name.local_name, "s");
        if let dfdl_core::infoset::state::ElementState::Value(DfdlValue::String(ref val_s)) =
            s.state
        {
            // Value "éA" proves p's bounding region spanned 3 bytes (2 UTF-8 characters).
            assert_eq!(val_s, "éA", "p/s must receive 'éA'");
        } else {
            panic!("Expected Value(String) state for p/s");
        }

        // Assert tail captured only 'Z', confirming 'A' was not pushed out of p into tail.
        let dfdl_core::infoset::tree::InfosetNode::Element(ref tail) = root.children[1];
        assert_eq!(tail.name.local_name, "tail");
        if let dfdl_core::infoset::state::ElementState::Value(DfdlValue::String(ref val_tail)) =
            tail.state
        {
            // Value "Z" proves tail started cleanly at byte offset 3.
            assert_eq!(val_tail, "Z", "tail must receive 'Z', not 'AZ'");
        } else {
            panic!("Expected Value(String) state for tail");
        }
    }

    /// Reproduction test for Issue F3: an explicit-length `<xs:choice>` must consume the
    /// full `ChoiceUnused` trailing region and fail if the input stream is truncated.
    ///
    /// When `dfdl:choiceLengthKind="explicit"` and `dfdl:choiceLength="4"` (bytes), selecting
    /// `Branch1` (`dfdl:length="1"`) leaves 3 bytes of `ChoiceUnused` padding within the choice
    /// grammar region. Skipping the trailing region without checking available stream length
    /// would falsely accept a 1-byte input.
    ///
    /// # Regression Background
    /// Per DFDL 1.0 §15.1.2, `ChoiceUnused` is a physical grammar region of the explicit-length
    /// choice that must exist in the input stream after the selected branch finishes. Clamping
    /// skip-to-end at EOF instead of checking bit availability masks truncated inputs.
    ///
    /// # Schema Structure
    /// - Format defaults: `representation="text"`, `encoding="UTF-8"`, `lengthUnits="bytes"`.
    /// - `<xs:choice>` sets `dfdl:choiceLengthKind="explicit"` and `dfdl:choiceLength="4"` (bytes).
    /// - Single branch `Branch1` (`xs:string`, `dfdl:length="1"` byte), leaving 3 `ChoiceUnused` bytes.
    ///
    /// # Verification
    /// - Case 1: Parsing 1-byte `b"A"` fails with a parse error because 3 `ChoiceUnused` bytes are missing.
    /// - Case 2: Parsing 4-byte `b"A***"` succeeds, skipping `***` and setting `Branch1` to `"A"`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196)
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
    #[test]
    fn choice_unused_region_must_not_hide_truncated_input() {
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::BitReader;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::ParserEngine;        use dfdl_schema::SchemaCompiler;

        // Compile schema with a 4-byte explicit choice containing a 1-byte branch.
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" representation="text" lengthUnits="bytes"
                 alignment="1" alignmentUnits="bytes" encoding="UTF-8"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:choice dfdl:choiceLengthKind="explicit" dfdl:choiceLength="4">
                <xs:element name="Branch1" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1"/>
            </xs:choice>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Compile schema with explicit 4-byte choice over a 1-byte branch.
        let schema = compiler
            .compile_str(xml)
            .expect("Compile schema with explicit choice of length 4 bytes");

        // 1. Truncated input: only 1 byte 'A', missing the 3-byte ChoiceUnused region.
        // Must fail with Parse Error, not succeed silently.
        let truncated_data = b"A";
        let src = SliceByteSource::new(truncated_data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Attempt parse on truncated input and assert an error is returned when skipping ChoiceUnused.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let parse_res = parser.parse_document();
        // Even though Branch1 succeeded on byte 0 ('A'), advancing past the 4-byte choice fails at EOF.
        assert!(
            parse_res.is_err(),
            "Parsing truncated 1-byte input for a 4-byte explicit choice must fail"
        );

        // 2. Full input: 1 byte 'A' followed by 3 bytes of ChoiceUnused padding ('*').
        // Must succeed and parse Branch1 as "A" while discarding the 3 unused bytes.
        let full_data = b"A***";
        let src_full = SliceByteSource::new(full_data);
        let mut reader_full = BitReader::new(
            src_full,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        // Parse the complete 4-byte stream and verify Branch1 equals "A".
        let mut parser_full = ParserEngine::new(&schema, &mut reader_full);
        let doc = parser_full
            .parse_document()
            .expect("Parsing full 4-byte input for explicit choice must succeed");

        // Assert Root has 1 child (Branch1) and its value excludes the '***' ChoiceUnused padding.
        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.children.len(), 1);
        // Extract Branch1 and confirm only the 1-byte element payload was retained in the infoset.
        let dfdl_core::infoset::tree::InfosetNode::Element(ref b1) = root.children[0];
        assert_eq!(b1.name.local_name, "Branch1");
        if let dfdl_core::infoset::state::ElementState::Value(DfdlValue::String(ref val)) = b1.state
        {
            assert_eq!(val, "A");
        } else {
            panic!("Expected Value(String) state for Branch1");
        }
    }

    /// Reproduction test 1 for Issue F2: unparsing an explicit-length complex element whose
    /// children occupy fewer bytes than `dfdl:length` must pad `ContentUnused` with `dfdl:fillByte`.
    ///
    /// Here `Comp` has `dfdl:lengthKind="explicit"`, `dfdl:length="4"`, `dfdl:lengthUnits="bytes"`,
    /// while its sole child `Item` writes 1 byte (`"A"` = `65`). With `dfdl:fillByte="%#r20;"`
    /// (`0x20` = `32`), the unparser must emit 3 fill bytes after `Item`.
    ///
    /// # Regression Background
    /// Per DFDL 1.0 §12.3.7.3, a complex element with explicit length defines a fixed
    /// content region; any remaining bits/bytes after unparsing its children (`ContentUnused`)
    /// must be filled with `dfdl:fillByte` rather than left unwritten.
    ///
    /// # Schema Structure
    /// - Format defaults: `representation="text"`, `encoding="UTF-8"`, `lengthUnits="bytes"`,
    ///   `fillByte="%#r20;"` (ASCII space `0x20`).
    /// - Complex element `Comp`: `dfdl:lengthKind="explicit"`, `dfdl:length="4"`, `dfdl:lengthUnits="bytes"`.
    /// - Child element `Item`: `xs:string`, `dfdl:lengthKind="explicit"`, `dfdl:length="1"` byte.
    ///
    /// # Verification
    /// - Builds an infoset `<Root><Comp><Item>A</Item></Comp></Root>`.
    /// - Unparses via `UnparserEngine`, flushes the `BitWriter`, and asserts output bytes
    ///   equal `[65, 32, 32, 32]`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157)
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
    #[test]
    fn complex_explicit_length_must_fill_unused_region() {
        use dfdl_core::infoset::events::InfosetEvent;
        use dfdl_core::infoset::tree::InfosetBuilder;
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::BitWriter;
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::UnparserEngine;        use dfdl_core::types::QName;
        use dfdl_schema::SchemaCompiler;

        // Compile schema with fillByte=0x20 (%#r20;) and 4-byte explicit complex Comp wrapping 1-byte Item.
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" representation="text" lengthUnits="bytes"
                 alignment="1" alignmentUnits="bytes" encoding="UTF-8" fillByte="%#r20;"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="Comp" dfdl:lengthKind="explicit" dfdl:length="4" dfdl:lengthUnits="bytes">
                    <xs:complexType>
                        <xs:sequence>
                            <xs:element name="Item" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1"/>
                        </xs:sequence>
                    </xs:complexType>
                </xs:element>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Compile schema with 4-byte Comp and 1-byte child Item.
        let schema = compiler
            .compile_str(xml)
            .expect("Compile schema with explicit complex element of length 4 bytes");

        // Construct infoset containing Root -> Comp -> Item("A").
        // Unqualified local QNames match elementFormDefault="unqualified" (default in XSD).
        let mut builder = InfosetBuilder::new();
        // Start document and open Root -> Comp container elements.
        builder.push_event(InfosetEvent::StartDocument).unwrap();
        builder
            .push_event(InfosetEvent::StartElement {
                name: QName::local("Root"),
                is_nil: false,
            })
            .unwrap();
        builder
            .push_event(InfosetEvent::StartElement {
                name: QName::local("Comp"),
                is_nil: false,
            })
            .unwrap();
        // Item emits 1 byte ('A' = 65), leaving 3 unused bytes inside Comp's 4-byte region.
        builder
            .push_event(InfosetEvent::SimpleValue {
                name: QName::local("Item"),
                value: DfdlValue::String("A".to_string()),
            })
            .unwrap();
        // Close Comp, Root, and document to finalize the infoset tree.
        builder
            .push_event(InfosetEvent::EndElement {
                name: QName::local("Comp"),
            })
            .unwrap();
        builder
            .push_event(InfosetEvent::EndElement {
                name: QName::local("Root"),
            })
            .unwrap();
        builder.push_event(InfosetEvent::EndDocument).unwrap();

        let doc = builder.build().expect("Build infoset");

        // Prepare BitWriter over VecByteSink and unparse the infoset.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        // Unparse Comp; after Item finishes, the unparser pads 3 bytes using fillByte (0x20).
        // Without ContentUnused fill-byte emission, only 1 byte [65] would be written.
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser
            .unparse_document(&doc)
            .expect("Unparse document with explicit 4-byte complex parent");

        // Flush writer to ensure any buffered partial-byte state is committed, then extract bytes.
        // Calling into_sink().into_vec() transfers ownership of the underlying VecByteSink buffer.
        writer.flush().unwrap();
        let bytes = writer.into_sink().into_vec();

        // Must output 'A' (65) followed by 3 space fillBytes (32, 32, 32)
        // Confirming exact 4-byte alignment with Comp's explicit length and ASCII space padding.
        assert_eq!(bytes, vec![65, 32, 32, 32]);
    }

    /// Reproduction test 2 for Issue F2: unparsing a complex element whose children exceed
    /// its explicit `dfdl:length` must fail with an unparse error rather than overflowing.
    ///
    /// Here `Comp` declares `dfdl:length="1"` (byte) while its child `Item` declares
    /// `dfdl:length="2"` (bytes) and carries `"AB"`. The unparser must detect that the
    /// serialized child content (2 bytes) exceeds `Comp`'s explicit length region (1 byte).
    ///
    /// # Regression Background
    /// Companion to `complex_explicit_length_must_fill_unused_region`: checks the opposite
    /// boundary condition where child content exceeds the parent's explicit length budget,
    /// which must surface an unparse error instead of corrupting subsequent sibling offsets.
    ///
    /// # Schema Structure
    /// - Complex element `Comp`: `dfdl:lengthKind="explicit"`, `dfdl:length="1"` byte.
    /// - Child element `Item`: `xs:string`, `dfdl:lengthKind="explicit"`, `dfdl:length="2"` bytes.
    ///
    /// # Verification
    /// - Builds an infoset `<Root><Comp><Item>AB</Item></Comp></Root>`.
    /// - Calls `UnparserEngine::unparse_document` and asserts `res.is_err()`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157)
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
    #[test]
    fn complex_explicit_length_must_reject_overflow() {
        use dfdl_core::infoset::events::InfosetEvent;
        use dfdl_core::infoset::tree::InfosetBuilder;
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::BitWriter;
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::UnparserEngine;        use dfdl_core::types::QName;
        use dfdl_schema::SchemaCompiler;

        // Compile schema where 1-byte explicit complex Comp contains a 2-byte explicit child Item.
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" representation="text" lengthUnits="bytes"
                 alignment="1" alignmentUnits="bytes" encoding="UTF-8" fillByte="%#r20;"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="Comp" dfdl:lengthKind="explicit" dfdl:length="1" dfdl:lengthUnits="bytes">
                    <xs:complexType>
                        <xs:sequence>
                            <xs:element name="Item" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="2"/>
                        </xs:sequence>
                    </xs:complexType>
                </xs:element>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Compile schema where 1-byte Comp encloses 2-byte Item.
        let schema = compiler
            .compile_str(xml)
            .expect("Compile schema with explicit complex element of length 1 byte");

        // Construct infoset with 2-byte value "AB" inside 1-byte Comp.
        // Note: InfosetBuilder validates XML nesting, not physical DFDL byte lengths.
        let mut builder = InfosetBuilder::new();
        // Start document and open Root -> Comp container elements.
        builder.push_event(InfosetEvent::StartDocument).unwrap();
        builder
            .push_event(InfosetEvent::StartElement {
                name: QName::local("Root"),
                is_nil: false,
            })
            .unwrap();
        builder
            .push_event(InfosetEvent::StartElement {
                name: QName::local("Comp"),
                is_nil: false,
            })
            .unwrap();
        // Item writes 2 bytes ("AB"), exceeding Comp's 1-byte explicit content bound.
        builder
            .push_event(InfosetEvent::SimpleValue {
                name: QName::local("Item"),
                value: DfdlValue::String("AB".to_string()),
            })
            .unwrap();
        // Close Comp, Root, and document prior to running UnparserEngine.
        builder
            .push_event(InfosetEvent::EndElement {
                name: QName::local("Comp"),
            })
            .unwrap();
        builder
            .push_event(InfosetEvent::EndElement {
                name: QName::local("Root"),
            })
            .unwrap();
        builder.push_event(InfosetEvent::EndDocument).unwrap();

        let doc = builder.build().expect("Build infoset");

        // Attempt unparsing into BitWriter and assert overflow fails cleanly rather than emitting 2 bytes.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        // Execute unparse and verify the explicit-length overflow triggers an unparse error.
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        let res = unparser.unparse_document(&doc);

        assert!(
            res.is_err(),
            "Unparsing 2 bytes into a complex element with explicit length 1 byte must fail"
        );
    }

    /// Compliance regression suite verifying Part I compile-time Schema Definition Errors (SDE)
    /// and Part II runtime `ValidationMode` gating across both `ParserEngine` and `UnparserEngine`.
    ///
    /// # Architecture & Error-Phase Separation
    /// DFDL distinguishes compile-time Schema Definition Errors (cases 1–3, which must reject
    /// invalid schemas unconditionally during `SchemaCompiler::compile_str`) from runtime
    /// validation checks on instance data (cases 4–5, which are controlled by `ValidationMode`).
    ///
    /// # Schema Structure
    /// - Case 1 (`xml_overflow`): `xs:byte` with `dfdl:length="16"` and `dfdl:lengthUnits="bits"`.
    /// - Case 2 (`xml_zoned_float`): `xs:float` with `dfdl:textNumberRep="zoned"` and `dfdl:length="4"`.
    /// - Case 3 (`xml_bad_assert`): `xs:int` containing `<dfdl:assert test="{ 5 = 5 }"/>`.
    /// - Cases 4–5 (`xml_facet`): `Min5` restricting `xs:integer` via `<xs:minInclusive value="5"/>`
    ///   with `dfdl:length="2"` and `dfdl:fillByte="%SP;"`.
    ///
    /// # Verification
    /// 1. **Static binary integer bit-width overflow**: `xs:byte` with `dfdl:length="16"` in
    ///    `bits` fails `SchemaCompiler::compile_str` with `"Length in bits 16 out of range"`.
    /// 2. **Incompatible zoned representation**: `xs:float` with `dfdl:textNumberRep="zoned"`
    ///    fails compilation with `"textNumberRep=\"zoned\" cannot be used with xs:float"`.
    /// 3. **Malformed assert expression**: invalid expression syntax inside `<dfdl:assert>`
    ///    fails compilation instead of being silently ignored.
    /// 4. **Parser facet validation**: `xs:minInclusive value="5"` on input `b"03"` succeeds
    ///    under `ValidationMode::Off` and fails with `DFDLErrorKind::Validation` under
    ///    `ValidationMode::Limited`.
    /// 5. **Unparser facet validation**: unparsing `DfdlValue::Long(3)` against `Min5` succeeds
    ///    under `ValidationMode::Off` and fails with `DFDLErrorKind::Validation` under
    ///    `ValidationMode::Limited`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
    /// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125)
    /// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    #[test]
    fn test_compliance_review_part1_part2_fixes() {
        use dfdl_core::kernel::parser::ValidationMode;
        use dfdl_core::kernel::unparser::UnparserEngine;
        use dfdl_core::kernel::ParserEngine;
        use dfdl_schema::SchemaCompiler;

        // Reuse a single SchemaCompiler instance across the five independent sub-checks.
        let compiler = SchemaCompiler::new();

        // 1. Static binary integer bit range overflow must fail at schema compile time (§13.7.1)
        // xs:byte supports at most 8 bits; requesting 16 bits must raise a compile-time SDE.
        let xml_overflow = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" representation="binary" alignment="1" alignmentUnits="bits"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="val" type="xs:byte" dfdl:lengthKind="explicit" dfdl:length="16" dfdl:lengthUnits="bits"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
        // Compile and assert error contains the exact bit-range diagnostic.
        let res_overflow = compiler.compile_str(xml_overflow);
        // Compilation must fail eagerly before any runtime ParserEngine is constructed.
        assert!(
            res_overflow.is_err(),
            "Compile must reject 16-bit xs:byte at schema load time"
        );
        // Inspect the returned SDE message to confirm the offending bit length (16) is reported.
        let err_overflow = res_overflow.unwrap_err();
        assert!(
            err_overflow
                .message
                .as_str()
                .contains("Length in bits 16 out of range"),
            "Error must specify bit length overflow: {}",
            err_overflow.message.as_str()
        );

        // 2. Incompatible textNumberRep="zoned" on xs:float must fail at schema compile time (§13.7.4)
        // Zoned decimal representation is restricted to integer/decimal types, never binary/text floats.
        let xml_zoned_float = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" representation="text" alignment="1" alignmentUnits="bytes"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="val" type="xs:float" dfdl:textNumberRep="zoned" dfdl:lengthKind="explicit" dfdl:length="4"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
        // Compile and verify error identifies the invalid zoned + xs:float combination.
        let res_zoned_float = compiler.compile_str(xml_zoned_float);
        // Zoned-float incompatibility is statically determinable at schema compilation time.
        assert!(
            res_zoned_float.is_err(),
            "Compile must reject zoned float at schema load time"
        );
        // Verify the error message names both textNumberRep="zoned" and xs:float.
        let err_zoned = res_zoned_float.unwrap_err();
        assert!(
            err_zoned
                .message
                .as_str()
                .contains("textNumberRep=\"zoned\" cannot be used with xs:float"),
            "Error must identify invalid zoned float: {}",
            err_zoned.message.as_str()
        );

        // 3. Malformed assert expression syntax must fail at schema compile time (§9.5)
        // Verify compile_str rejects invalid XPath/DFDL test syntax instead of ignoring the assertion.
        // Note: `{ 5 = 5 }` fails the expression parser/validator because `=` is invalid syntax here.
        let xml_bad_assert = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" representation="text" alignment="1" alignmentUnits="bytes"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="val" type="xs:int" dfdl:lengthKind="explicit" dfdl:length="2">
                    <xs:annotation>
                        <xs:appinfo source="http://www.ogf.org/dfdl/">
                            <dfdl:assert test="{ 5 = 5 }"/>
                        </xs:appinfo>
                    </xs:annotation>
                </xs:element>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
        // Compile and confirm the malformed assert expression raises a Schema Definition Error.
        let res_bad_assert = compiler.compile_str(xml_bad_assert);
        assert!(
            res_bad_assert.is_err(),
            "Compile must reject malformed assert expression at load time"
        );

        // 4. Facet validation respects ValidationMode in ParserEngine
        // Compile a simpleType Min5 restricting xs:integer to values >= 5.
        let xml_facet = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" representation="text" alignment="1" alignmentUnits="bytes" encoding="UTF-8"/>
    <xs:simpleType name="Min5">
        <xs:restriction base="xs:integer">
            <xs:minInclusive value="5"/>
        </xs:restriction>
    </xs:simpleType>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="val" type="Min5" dfdl:lengthKind="explicit" dfdl:length="2" dfdl:fillByte="%SP;"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
        // Compile the facet-restricted schema once and reuse it for both parser and unparser checks.
        let schema_facet = compiler
            .compile_str(xml_facet)
            .expect("Compile schema with Min5 facet");

        // ValidationMode::Off must parse without error (§21)
        // Input "03" violates minInclusive=5, but Off mode skips facet checking.
        let src_off = SliceByteSource::new(b"03");
        let mut r_off = BitReader::new(
            src_off,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Set ValidationMode::Off and verify parse succeeds despite value 3 < 5.
        let mut parser_off = ParserEngine::new(&schema_facet, &mut r_off);
        parser_off.set_validation_mode(ValidationMode::Off);
        let doc_off = parser_off.parse_document();
        assert!(
            doc_off.is_ok(),
            "ValidationMode::Off must not fail on facet violation"
        );

        // ValidationMode::Limited must return validation error (§21)
        // Same "03" input must fail with DFDLErrorKind::Validation when Limited mode is active.
        let src_lim = SliceByteSource::new(b"03");
        let mut r_lim = BitReader::new(
            src_lim,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Enable Limited validation and assert DFDLErrorKind::Validation is returned.
        let mut parser_lim = ParserEngine::new(&schema_facet, &mut r_lim);
        parser_lim.set_validation_mode(ValidationMode::Limited);
        let doc_lim = parser_lim.parse_document();
        // Assert both failure and exact Validation error variant (not Parse error).
        assert!(
            doc_lim.is_err(),
            "ValidationMode::Limited must return validation error on facet violation"
        );
        assert_eq!(doc_lim.unwrap_err().kind, DFDLErrorKind::Validation);

        // 5. UnparserEngine respects ValidationMode::Limited
        // Build an infoset with val = 3 (violates Min5's minInclusive=5 constraint).
        let mut bld = InfosetBuilder::new();
        // Open document and Root element, then emit val = Long(3) and close scopes.
        bld.push_event(InfosetEvent::StartDocument).unwrap();
        bld.push_event(InfosetEvent::StartElement {
            name: QName::local("Root"),
            is_nil: false,
        })
        .unwrap();
        bld.push_event(InfosetEvent::SimpleValue {
            name: QName::local("val"),
            value: DfdlValue::Long(3),
        })
        .unwrap();
        bld.push_event(InfosetEvent::EndElement {
            name: QName::local("Root"),
        })
        .unwrap();
        bld.push_event(InfosetEvent::EndDocument).unwrap();
        let doc_unparse = bld.build().unwrap();

        // Under ValidationMode::Off, unparsing succeeds
        // Serializing val=3 without validation writes "03" without raising a facet error.
        let sink_off = VecByteSink::new();
        let mut w_off = BitWriter::new(
            sink_off,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Disable validation on UnparserEngine and confirm serialization completes cleanly.
        let mut unp_off = UnparserEngine::new(&schema_facet, &mut w_off);
        unp_off.set_validation_mode(ValidationMode::Off);
        let unp_off_res = unp_off.unparse_document(&doc_unparse);
        assert!(
            unp_off_res.is_ok(),
            "Unparsing must succeed under Off: {:?}",
            unp_off_res
        );

        // Under ValidationMode::Limited, unparsing reports validation error
        // Enabling Limited mode on UnparserEngine must reject val=3 with DFDLErrorKind::Validation.
        let sink_lim = VecByteSink::new();
        let mut w_lim = BitWriter::new(
            sink_lim,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Enable Limited validation on UnparserEngine and confirm facet violation fails with Validation error.
        let mut unp_lim = UnparserEngine::new(&schema_facet, &mut w_lim);
        unp_lim.set_validation_mode(ValidationMode::Limited);
        let unp_res = unp_lim.unparse_document(&doc_unparse);
        // Confirm unparse failure is classified as DFDLErrorKind::Validation.
        assert!(unp_res.is_err());
        assert_eq!(unp_res.unwrap_err().kind, DFDLErrorKind::Validation);
    }

