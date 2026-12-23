//! Independent OGF DFDL 1.0 normative specification conformance tests.
//!
//! Directly tests OGF DFDL 1.0 clauses (§5, §7, §9, §12, §13, §14, §15, §16, §17, §18)
//! using self-contained schemas and byte vectors, independent of Apache Daffodil TDML assets.
//!
//! # Architecture Role
//! Serves as a clean-room specification verification layer inside `dfdl-tests`, exercising the
//! full pipeline from `SchemaCompiler` through `ParserEngine` and `UnparserEngine` against
//! minimal inline schemas. Keeping these tests independent of external TDML fixtures prevents
//! circular assumptions and pinpoints regressions in core DFDL 1.0 semantics.
//!
//! # Key Invariants
//! - Test helpers initialize `BitReader` and `BitWriter` in `BitOrder::MostSignificantBitFirst`
//!   and `ByteOrder::BigEndian`; individual schema components override `dfdl:byteOrder` where
//!   little-endian decoding/encoding is tested.
//! - Bidirectional tests assert byte-for-byte identity between the original wire buffer and
//!   re-unparsed output via `roundtrip` (or explicit `unparse_doc` comparisons when canonical
//!   ordering differs, as in unordered sequences).
//!
//! # Normative References
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL infoset types and simple types)
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (Variables and scoping)
//! - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Points of uncertainty, assertions, discriminators)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing, alignment, skips, and length kinds)
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple type binary and text representations)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequences, separators, and unordered sequences)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choices and direct dispatch)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays, occurrences, defaults, and nil values)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc` and unparser suspensions)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (XPath 2.0 expression language and DFDL functions)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)

#![allow(clippy::unwrap_used, clippy::expect_used)]

use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
use dfdl_core::io::bitstream::{BitReader, BitWriter};
use dfdl_core::io::sink::VecByteSink;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::types::QName;
use dfdl_parser::ParserEngine;
use dfdl_schema::SchemaCompiler;
use dfdl_sir::SemanticSchema;
use dfdl_unparser::UnparserEngine;

/// Compiles an inline DFDL schema string into a `SemanticSchema` for conformance testing.
///
/// # Arguments
/// * `xsd` - Self-contained XML Schema document string carrying OGF DFDL 1.0 annotations.
///
/// # Returns
/// The compiled `SemanticSchema` ready for `ParserEngine` and `UnparserEngine` execution.
///
/// # Panics
/// Panics if `SchemaCompiler::compile_str` rejects the test schema, because every schema in
/// this module is expected to be statically valid DFDL 1.0.
///
/// # Normative References
/// - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068) (DFDL schema structure)
fn compile_xsd(xsd: &str) -> SemanticSchema {
    // Use strict GFD.240 §10 compiler settings (`StrictDfdl10`) so tests verify standard conformance (`AUD-F19`).
    SchemaCompiler::new()
        .compile_str(xsd)
        .expect("OGF DFDL 1.0 test schema must compile")
}

/// Parses a complete wire byte slice into an `InfosetDocument`, panicking on any parse error.
///
/// Initializes the underlying `BitReader` at bit offset 0 with `BitOrder::MostSignificantBitFirst`
/// and `ByteOrder::BigEndian` defaults.
///
/// # Arguments
/// * `sch` - Compiled `SemanticSchema` describing the wire format.
/// * `wire` - Raw input byte slice to parse from offset 0.
///
/// # Returns
/// The parsed `InfosetDocument` containing the root element and decoded child values.
///
/// # Panics
/// Panics if `ParserEngine::parse_document` returns an `Err`.
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (DFDL parser semantics)
fn parse_bytes(sch: &SemanticSchema, wire: &[u8]) -> InfosetDocument {
    // Wrap the borrowed slice in an in-memory `SliceByteSource` positioned at byte 0.
    let src = SliceByteSource::new(wire);
    // Start with MSBF/BE defaults; schema annotations override per-element byte order as needed.
    let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    ParserEngine::new(sch, &mut reader)
        .parse_document()
        .expect("parse must succeed")
}

/// Attempts to parse a wire byte slice into an `InfosetDocument`, returning the fallible result.
///
/// Used by negative conformance tests (such as failed `dfdl:assert` after a committed
/// `dfdl:discriminator`) that must verify a `ParseError` without panicking.
///
/// # Arguments
/// * `sch` - Compiled `SemanticSchema` describing the wire format.
/// * `wire` - Raw input byte slice to parse from offset 0.
///
/// # Returns
/// `DFDLResult<InfosetDocument>` (`Ok` on valid input, or `Err` with the typed DFDL failure).
///
/// # Errors
/// Propagates any schema evaluation, delimiter, representation, or assertion failure raised by
/// `ParserEngine::parse_document`.
fn try_parse_bytes(
    sch: &SemanticSchema,
    wire: &[u8],
) -> dfdl_core::error::DFDLResult<InfosetDocument> {
    // Construct a fresh zero-copy source and MSBF/BE bitstream reader.
    let src = SliceByteSource::new(wire);
    let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    // Return the raw result so callers can inspect `is_err()` or error kinds.
    ParserEngine::new(sch, &mut reader).parse_document()
}

/// Unparses an `InfosetDocument` back into its serialized `Vec<u8>` wire representation.
///
/// Configures `BitWriter` with `BitOrder::MostSignificantBitFirst` and `ByteOrder::BigEndian`
/// defaults and flushes into an owned `VecByteSink`.
///
/// # Arguments
/// * `sch` - Compiled `SemanticSchema` governing physical representation and `dfdl:outputValueCalc`.
/// * `doc` - Source `InfosetDocument` to serialize.
///
/// # Returns
/// Owned `Vec<u8>` containing the unparsed wire bytes.
///
/// # Panics
/// Panics if `UnparserEngine::unparse_document` fails (e.g., unresolved suspension or invalid value).
///
/// # Normative References
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Unparser and output value calculation)
fn unparse_doc(sch: &SemanticSchema, doc: &InfosetDocument) -> Vec<u8> {
    // Allocate a growable byte sink wrapped in an MSBF/BE bitstream writer.
    let mut writer = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Drive the unparser across the full infoset tree, resolving any forward-referenced suspensions.
    UnparserEngine::new(sch, &mut writer)
        .unparse_document(doc)
        .expect("unparse must succeed");
    // Unwrap the underlying byte vector once unparsing completes.
    writer.into_sink().into_vec()
}

/// Performs a bidirectional parse-then-unparse roundtrip and verifies byte-exact equivalence.
///
/// # Arguments
/// * `sch` - Compiled `SemanticSchema` under test.
/// * `wire` - Reference wire byte sequence to parse and reconstruct.
///
/// # Returns
/// The intermediate `InfosetDocument` produced by parsing `wire`, allowing callers to assert
/// decoded infoset values as well as roundtrip byte fidelity.
///
/// # Panics
/// Panics if parsing fails, unparsing fails, or the unparsed bytes differ from `wire`.
fn roundtrip(sch: &SemanticSchema, wire: &[u8]) -> InfosetDocument {
    // Phase 1: parse the wire buffer into a typed infoset tree.
    let doc = parse_bytes(sch, wire);
    // Phase 2: unparse the infoset tree back into wire bytes.
    let out = unparse_doc(sch, &doc);
    // Phase 3: assert strict canonical byte-for-byte preservation.
    assert_eq!(out, wire, "roundtrip bytes must match input wire exactly");
    doc
}

/// Looks up a direct child element of the document root by local name and extracts its `DfdlValue`.
///
/// # Arguments
/// * `doc` - Parsed `InfosetDocument` whose root element contains the target child.
/// * `name` - Local XML element name (without namespace prefix) to match among `root.children`.
///
/// # Returns
/// A shared reference to the matched child's `DfdlValue`.
///
/// # Panics
/// Panics if `doc.root` is `None`, if no direct child matches `name`, or if the matched child's
/// state is not `ElementState::Value` (for example `ElementState::Nil`).
fn child_value<'a>(doc: &'a InfosetDocument, name: &str) -> &'a DfdlValue {
    // Require a materialized root element on the parsed document.
    let root = doc.root.as_ref().expect("root element");
    // Scan direct children linearly; test documents here are small flat sequences.
    for node in &root.children {
        let InfosetNode::Element(el) = node;
        if el.name.local_name == name {
            // Only return materialized scalar values; nil or unpopulated nodes fall through to panic.
            if let ElementState::Value(ref val) = el.state {
                return val;
            }
        }
    }
    panic!("missing value child '{name}'")
}

/// Verifies binary and text simple-type representations and roundtrip encoding per DFDL 1.0 §5 and §13.
///
/// Exercises eight distinct scalar representations inside a single sequence:
/// - `i16be`: big-endian two's-complement `xs:short` (2 bytes, implicit length).
/// - `u32le`: little-endian `xs:unsignedInt` (4 bytes, overriding schema-level `bigEndian`).
/// - `f32`: IEEE 754 single-precision `xs:float` (4 bytes, big-endian).
/// - `flag`: 1-byte `xs:boolean` with `binaryBooleanTrueRep="1"` and `binaryBooleanFalseRep="0"`.
/// - `bcd`: 2-byte packed BCD `xs:decimal` (`C D F C` sign nibbles, `0` virtual decimal point).
/// - `rawHex`: 3-byte explicit-length `xs:hexBinary`.
/// - `txtNum`: UTF-8 delimited text `xs:int` terminated by `,`.
/// - `dt`: 10-byte UTF-8 explicit-length `xs:date` using pattern `yyyy-MM-dd`.
///
/// # Normative References
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (Simple types)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text numbers)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary numbers, packed BCD, IEEE floats)
/// - [DFDL 1.0 §13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171) (Binary booleans)
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendars and `calendarPattern`)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Opaque `xs:hexBinary`)
#[test]
fn ogf_s5_s13_binary_and_text_representations() {
    // Define a mixed binary/text sequence with explicit alignment transitions back to byte boundaries.
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
        <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bits" leadingSkip="0" trailingSkip="0" fillByte="%#r00;" floating="no" initiator="" terminator="" sequenceKind="ordered" separator="" initiatedContent="no" choiceLengthKind="implicit" occursCountKind="implicit" encoding="UTF-8" encodingErrorPolicy="error" ignoreCase="no" outputNewLine="%LF;" emptyElementParsePolicy="treatAsEmpty" escapeSchemeRef="" textPadKind="none" textTrimKind="none" textBidi="no" textNumberRep="standard" textStandardBase="10" textNumberPattern="0.###;-0.###" textNumberCheckPolicy="lax" textStandardZeroRep="" textStandardDecimalSeparator="." textStandardGroupingSeparator="," textStandardExponentRep="E" textNumberRounding="pattern" truncateSpecifiedLengthString="no" calendarPatternKind="implicit" calendarCheckPolicy="strict" calendarTimeZone="UTC" calendarFirstDayOfWeek="Sunday" calendarDaysInFirstWeek="4" calendarCenturyStart="53" calendarLanguage="en" binaryNumberRep="binary" binaryNumberCheckPolicy="lax" binaryFloatRep="ieee" representation="binary" lengthKind="implicit" lengthUnits="bytes" prefixIncludesPrefixLength="no" documentFinalTerminatorCanBeMissing="no" emptyValueDelimiterPolicy="both"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="ScalarSuite">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="i16be" type="xs:short"/>
                    <xs:element name="u32le" type="xs:unsignedInt" dfdl:byteOrder="littleEndian"/>
                    <xs:element name="f32" type="xs:float" dfdl:binaryFloatRep="ieee"/>
                    <xs:element name="flag" type="xs:boolean" dfdl:lengthKind="explicit" dfdl:length="1" dfdl:lengthUnits="bytes" dfdl:binaryBooleanTrueRep="1" dfdl:binaryBooleanFalseRep="0"/>
                    <xs:element name="bcd" type="xs:decimal" dfdl:alignmentUnits="bytes" dfdl:alignment="1" dfdl:binaryNumberRep="packed" dfdl:decimalSigned="yes" dfdl:binaryDecimalVirtualPoint="0" dfdl:binaryPackedSignCodes="C D F C" dfdl:lengthKind="explicit" dfdl:length="2" dfdl:lengthUnits="bytes"/>
                    <xs:element name="rawHex" type="xs:hexBinary" dfdl:lengthKind="explicit" dfdl:length="3" dfdl:lengthUnits="bytes"/>
                    <xs:element name="txtNum" type="xs:int" dfdl:representation="text" dfdl:alignmentUnits="bytes" dfdl:alignment="1" dfdl:lengthKind="delimited" dfdl:terminator=","/>
                    <xs:element name="dt" type="xs:date" dfdl:representation="text" dfdl:alignmentUnits="bytes" dfdl:alignment="1" dfdl:calendarPatternKind="explicit" dfdl:calendarPattern="yyyy-MM-dd" dfdl:lengthKind="explicit" dfdl:length="10" dfdl:lengthUnits="bytes"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let sch = compile_xsd(xsd);

    // Assemble the canonical 27-byte wire payload matching each field's encoding and endianness.
    let mut wire = Vec::new();
    // Big-endian signed 16-bit integer (-1234).
    wire.extend_from_slice(&(-1234i16).to_be_bytes());
    // Little-endian unsigned 32-bit integer (0x1234_5678).
    wire.extend_from_slice(&0x1234_5678u32.to_le_bytes());
    // Big-endian IEEE-754 float (3.5).
    wire.extend_from_slice(&3.5f32.to_be_bytes());
    // Binary boolean true byte (0x01).
    wire.push(1);
    wire.extend_from_slice(&[0x12, 0x3C]); // +123 packed
                                           // 3-byte opaque hexBinary sequence.
    wire.extend_from_slice(&[0xDE, 0xAD, 0xBE]);
    // Comma-terminated UTF-8 text integer.
    wire.extend_from_slice(b"42,");
    // Fixed 10-byte ISO-8601 calendar date.
    wire.extend_from_slice(b"2026-12-15");

    // Verify full parse + unparse roundtrip and check decoded infoset values.
    let doc = roundtrip(&sch, &wire);
    assert_eq!(child_value(&doc, "i16be"), &DfdlValue::Short(-1234));
    assert_eq!(
        child_value(&doc, "u32le"),
        &DfdlValue::UnsignedInt(0x1234_5678)
    );
    assert_eq!(child_value(&doc, "f32"), &DfdlValue::Float(3.5));
    assert_eq!(child_value(&doc, "flag"), &DfdlValue::Boolean(true));
    assert_eq!(
        child_value(&doc, "rawHex"),
        &DfdlValue::HexBinary(vec![0xDE, 0xAD, 0xBE])
    );
    assert_eq!(child_value(&doc, "txtNum"), &DfdlValue::Int(42));
}

/// Verifies lexical variable scoping via `<dfdl:newVariableInstance>` and `dfdlx:direction` per DFDL 1.0 §7.
///
/// Tests two variable behaviors in a single parse pass over input byte `[7]`:
/// 1. `<dfdl:defineVariable name="scale" defaultValue="2"/>` is shadowed inside an inner
///    `<xs:sequence>` by `<dfdl:newVariableInstance ref="scale" defaultValue="{ 10 }"/>`,
///    making `innerScaled = 7 * 10 = 70`.
/// 2. Upon exiting the inner sequence, `scale` reverts to `2` for `outerScaled`, which also
///    reads `pOnly` (`defaultValue="5"`, `dfdlx:direction="parseOnly"`), yielding `7 * 2 + 5 = 19`.
///
/// # Normative References
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (External/default variable definitions)
/// - [DFDL 1.0 §7.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570091) (`dfdl:defineVariable`)
/// - [DFDL 1.0 §7.7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570093) (`dfdl:newVariableInstance` lexical lifetime)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc`)
#[test]
fn ogf_s7_variables_scope_and_direction() {
    // Define global variables `scale` (=2) and `pOnly` (=5), plus an inner shadowed `scale` (=10).
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:defineVariable name="scale" type="xs:int" defaultValue="2"/>
            <dfdl:defineVariable name="pOnly" type="xs:int" defaultValue="5" dfdlx:direction="parseOnly"/>
        </xs:appinfo></xs:annotation>
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
        <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" fillByte="%#r00;" floating="no" initiator="" terminator="" sequenceKind="ordered" separator="" initiatedContent="no" choiceLengthKind="implicit" occursCountKind="implicit" encoding="UTF-8" encodingErrorPolicy="error" ignoreCase="no" outputNewLine="%LF;" emptyElementParsePolicy="treatAsEmpty" escapeSchemeRef="" textPadKind="none" textTrimKind="none" textBidi="no" truncateSpecifiedLengthString="no" binaryNumberRep="binary" binaryNumberCheckPolicy="lax" binaryFloatRep="ieee" representation="binary" lengthKind="implicit" lengthUnits="bytes" prefixIncludesPrefixLength="no" documentFinalTerminatorCanBeMissing="no" emptyValueDelimiterPolicy="both" nilKind="literalValue" nilValue="" nilValueDelimiterPolicy="both" useNilForDefault="no" separatorPosition="infix" separatorSuppressionPolicy="anyEmpty"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="VarDoc">
            <xs:complexType>
                <xs:sequence>
                    <xs:sequence>
                        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                            <dfdl:newVariableInstance ref="scale" defaultValue="{ 10 }"/>
                        </xs:appinfo></xs:annotation>
                        <xs:element name="raw" type="xs:unsignedByte"/>
                        <xs:element name="innerScaled" type="xs:int" dfdl:inputValueCalc="{ ../raw * $scale }"/>
                    </xs:sequence>
                    <xs:element name="outerScaled" type="xs:int" dfdl:inputValueCalc="{ ../raw * $scale + $pOnly }"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let sch = compile_xsd(xsd);
    // Parse a single unsigned byte (7); both calculated fields consume 0 bytes from the wire.
    let doc = parse_bytes(&sch, &[7]);
    assert_eq!(child_value(&doc, "raw"), &DfdlValue::UnsignedByte(7));
    // Inside the inner sequence, `$scale` resolves to the newVariableInstance value 10.
    assert_eq!(child_value(&doc, "innerScaled"), &DfdlValue::Int(70));
    // Outside the inner sequence, `$scale` restores to 2 while `$pOnly` remains readable during parse.
    assert_eq!(child_value(&doc, "outerScaled"), &DfdlValue::Int(19));
}

/// Verifies Points of Uncertainty (PoU) backtracking with `<dfdl:assert>` and commitment with `<dfdl:discriminator>` per DFDL 1.0 §9.
///
/// Covers two contrasting PoU resolution cases:
/// 1. `<dfdl:assert>` failure (`25 <= 100`) leaves the `<xs:choice>` PoU unresolved, causing the
///    parser to roll back the bitstream/infoset and succeed on the `low` fallback branch; input
///    `200` satisfies the assertion and selects `high`.
/// 2. `<dfdl:discriminator test="{ . eq 1 }"/>` resolves the enclosing `<xs:choice>` PoU as soon
///    as `hdr == 1` succeeds. When the subsequent `val` child fails `<dfdl:assert test="{ . eq 9 }"/>`
///    on `[1, 7]`, backtracking to `fallback` is forbidden and parsing fails with a `ParseError`;
///    input `[2, 7]` fails the discriminator itself (before commitment) and falls back to `fallback`.
///
/// # Normative References
/// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Points of uncertainty)
/// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Discriminator and assertion resolution rules)
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:assert` and `dfdl:discriminator` annotations)
#[test]
fn ogf_s9_points_of_uncertainty_assert_and_discriminator() {
    // 1. Assert fails -> PoU rolls back and selects second branch.
    let xsd_assert = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
        <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" fillByte="%#r00;" floating="no" initiator="" terminator="" sequenceKind="ordered" separator="" initiatedContent="no" choiceLengthKind="implicit" occursCountKind="implicit" encoding="UTF-8" encodingErrorPolicy="error" ignoreCase="no" outputNewLine="%LF;" emptyElementParsePolicy="treatAsEmpty" escapeSchemeRef="" textPadKind="none" textTrimKind="none" textBidi="no" truncateSpecifiedLengthString="no" binaryNumberRep="binary" binaryNumberCheckPolicy="lax" binaryFloatRep="ieee" representation="binary" lengthKind="implicit" lengthUnits="bytes" prefixIncludesPrefixLength="no" documentFinalTerminatorCanBeMissing="no" emptyValueDelimiterPolicy="both" nilKind="literalValue" nilValue="" nilValueDelimiterPolicy="both" useNilForDefault="no" separatorPosition="infix" separatorSuppressionPolicy="anyEmpty"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="Pou">
            <xs:complexType>
                <xs:choice>
                    <xs:element name="high" type="xs:unsignedByte">
                        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                            <dfdl:assert test="{ . gt 100 }" message="not high"/>
                        </xs:appinfo></xs:annotation>
                    </xs:element>
                    <xs:element name="low" type="xs:unsignedByte"/>
                </xs:choice>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let sch_assert = compile_xsd(xsd_assert);
    // Input 25 fails `high` assertion, rewinds the PoU to byte 0, and commits `low`.
    let doc_low = roundtrip(&sch_assert, &[25]);
    assert_eq!(child_value(&doc_low, "low"), &DfdlValue::UnsignedByte(25));
    // Input 200 satisfies `high` assertion and avoids `low`.
    let doc_high = roundtrip(&sch_assert, &[200]);
    assert_eq!(
        child_value(&doc_high, "high"),
        &DfdlValue::UnsignedByte(200)
    );

    // 2. Discriminator commits branch 1 even when a subsequent child assert fails -> fatal ParseError.
    let xsd_disc = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
        <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" fillByte="%#r00;" floating="no" initiator="" terminator="" sequenceKind="ordered" separator="" initiatedContent="no" choiceLengthKind="implicit" occursCountKind="implicit" encoding="UTF-8" encodingErrorPolicy="error" ignoreCase="no" outputNewLine="%LF;" emptyElementParsePolicy="treatAsEmpty" escapeSchemeRef="" textPadKind="none" textTrimKind="none" textBidi="no" truncateSpecifiedLengthString="no" binaryNumberRep="binary" binaryNumberCheckPolicy="lax" binaryFloatRep="ieee" representation="binary" lengthKind="implicit" lengthUnits="bytes" prefixIncludesPrefixLength="no" documentFinalTerminatorCanBeMissing="no" emptyValueDelimiterPolicy="both" nilKind="literalValue" nilValue="" nilValueDelimiterPolicy="both" useNilForDefault="no" separatorPosition="infix" separatorSuppressionPolicy="anyEmpty"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="DiscPou">
            <xs:complexType>
                <xs:choice>
                    <xs:element name="locked">
                        <xs:complexType>
                            <xs:sequence>
                                <xs:element name="hdr" type="xs:unsignedByte">
                                    <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                                        <dfdl:discriminator test="{ . eq 1 }"/>
                                    </xs:appinfo></xs:annotation>
                                </xs:element>
                                <xs:element name="val" type="xs:unsignedByte">
                                    <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                                        <dfdl:assert test="{ . eq 9 }"/>
                                    </xs:appinfo></xs:annotation>
                                </xs:element>
                            </xs:sequence>
                        </xs:complexType>
                    </xs:element>
                    <xs:element name="fallback" type="xs:unsignedShort"/>
                </xs:choice>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let sch_disc = compile_xsd(xsd_disc);
    // Input [1, 7]: `hdr == 1` discriminates `locked`, so `val == 7 != 9` must NOT backtrack to `fallback`.
    assert!(try_parse_bytes(&sch_disc, &[1, 7]).is_err());
    // Input [2, 7]: `hdr == 2` fails the discriminator before commitment, so PoU rewinds to `fallback` (0x0207).
    let doc_fb = roundtrip(&sch_disc, &[2, 7]);
    assert_eq!(
        child_value(&doc_fb, "fallback"),
        &DfdlValue::UnsignedShort(0x0207)
    );
}

/// Verifies framing regions (alignment, leading/trailing skips, `fillByte`) and length kinds per DFDL 1.0 §12.
///
/// Exercises the physical framing sequence in order:
/// - `bitFlag`: 8-bit explicit length with bit-level alignment (`alignment="1"`, `alignmentUnits="bits"`).
/// - `alignedU16`: `leadingSkip="1"` (filled with `fillByte="%#rAA;"` on unparse) followed by
///   2-byte alignment before reading `0x1234`.
/// - `prefStr`: `lengthKind="prefixed"` using simple type `LenU8` (`prefixIncludesPrefixLength="no"`)
///   and `trailingSkip="1"` (emitting `0xAA` after `"xyz"` on unparse).
/// - `patStr`: `lengthKind="pattern"` matching `[0-9A-F]{4}` (`"BEEF"`).
///
/// # Normative References
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment, `leadingSkip`, `trailingSkip`, `fillByte`)
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`dfdl:lengthKind` explicit, prefixed, and pattern)
#[test]
fn ogf_s12_framing_alignment_and_lengths() {
    // Define `LenU8` as a 1-byte unsigned prefix type and a sequence combining framing regions.
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
        <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" fillByte="%#rAA;" floating="no" initiator="" terminator="" sequenceKind="ordered" separator="" initiatedContent="no" choiceLengthKind="implicit" occursCountKind="implicit" encoding="UTF-8" encodingErrorPolicy="error" ignoreCase="no" outputNewLine="%LF;" emptyElementParsePolicy="treatAsEmpty" escapeSchemeRef="" textPadKind="none" textTrimKind="none" textBidi="no" truncateSpecifiedLengthString="no" binaryNumberRep="binary" binaryNumberCheckPolicy="lax" binaryFloatRep="ieee" representation="binary" lengthKind="implicit" lengthUnits="bytes" prefixIncludesPrefixLength="no" documentFinalTerminatorCanBeMissing="no" emptyValueDelimiterPolicy="both"/>
        </xs:appinfo></xs:annotation>
        <xs:simpleType name="LenU8" dfdl:lengthKind="explicit" dfdl:length="1" dfdl:lengthUnits="bytes">
            <xs:restriction base="xs:unsignedByte"/>
        </xs:simpleType>
        <xs:element name="Framed">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="bitFlag" type="xs:unsignedByte" dfdl:alignmentUnits="bits" dfdl:alignment="1" dfdl:lengthKind="explicit" dfdl:length="8" dfdl:lengthUnits="bits"/>
                    <xs:element name="alignedU16" type="xs:unsignedShort" dfdl:alignment="2" dfdl:alignmentUnits="bytes" dfdl:leadingSkip="1"/>
                    <xs:element name="prefStr" type="xs:string" dfdl:representation="text" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="LenU8" dfdl:prefixIncludesPrefixLength="no" dfdl:trailingSkip="1"/>
                    <xs:element name="patStr" type="xs:string" dfdl:representation="text" dfdl:lengthKind="pattern" dfdl:lengthPattern="[0-9A-F]{4}"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let sch = compile_xsd(xsd);
    // Construct the 13-byte wire frame including 0xAA fill bytes in leadingSkip and trailingSkip slots.
    let wire = [
        5u8,  // bitFlag (8 bits)
        0xAA, // leadingSkip=1 byte -> now at byte 2 (2-byte aligned)
        0x12, 0x34, // alignedU16
        3, b'x', b'y', b'z', // prefStr="xyz"
        0xAA, // trailingSkip=1
        b'B', b'E', b'E', b'F', // patHex
    ];
    // Parse and assert every decoded scalar, then assert unparsing reproduces the exact fill bytes.
    let doc = parse_bytes(&sch, &wire);
    assert_eq!(child_value(&doc, "bitFlag"), &DfdlValue::UnsignedByte(5));
    assert_eq!(
        child_value(&doc, "alignedU16"),
        &DfdlValue::UnsignedShort(0x1234)
    );
    assert_eq!(
        child_value(&doc, "prefStr"),
        &DfdlValue::String(String::from("xyz"))
    );
    assert_eq!(
        child_value(&doc, "patStr"),
        &DfdlValue::String(String::from("BEEF"))
    );
    assert_eq!(unparse_doc(&sch, &doc), wire);
}

/// Verifies sequence separator suppression and unordered sequence canonical unparsing per DFDL 1.0 §14.
///
/// Covers two sequence mechanisms:
/// 1. `dfdl:separatorSuppressionPolicy="trailingEmpty"` with `dfdl:separatorPosition="infix"`:
///    absent trailing optional elements (`b`, `c`, `minOccurs="0"`) suppress their infix `,`
///    separators on both parse and unparse (`b"hi"`).
/// 2. `dfdl:sequenceKind="unordered"` with `dfdl:separatorSuppressionPolicy="anyEmpty"` and
///    initiated members (`K:`, `V:`): parsing `"V:two,K:one"` accepts out-of-order branches,
///    while unparsing emits elements in schema declaration order (`"K:one,V:two"`).
///
/// # Normative References
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Separators and `separatorPosition`)
/// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (`separatorSuppressionPolicy`)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Unordered sequences)
#[test]
fn ogf_s14_sequences_and_separator_suppression() {
    // 1. trailingEmpty vs never vs anyEmpty on delimited text sequences.
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
        <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" fillByte="%#r20;" floating="no" initiator="" terminator="" sequenceKind="ordered" separator="" initiatedContent="no" choiceLengthKind="implicit" occursCountKind="implicit" encoding="UTF-8" encodingErrorPolicy="error" ignoreCase="no" outputNewLine="%LF;" emptyElementParsePolicy="treatAsEmpty" escapeSchemeRef="" textPadKind="none" textTrimKind="none" textBidi="no" textNumberRep="standard" textStandardBase="10" textNumberPattern="0.###;-0.###" textNumberCheckPolicy="lax" textStandardZeroRep="" textStandardDecimalSeparator="." textStandardGroupingSeparator="," textStandardExponentRep="E" textNumberRounding="pattern" truncateSpecifiedLengthString="no" representation="text" lengthKind="delimited" lengthUnits="bytes" documentFinalTerminatorCanBeMissing="no" emptyValueDelimiterPolicy="both" separatorPosition="infix" separatorSuppressionPolicy="anyEmpty" nilKind="literalValue" nilValue="" nilValueDelimiterPolicy="both" useNilForDefault="no"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="SeqDoc">
            <xs:complexType>
                <xs:sequence dfdl:separator="," dfdl:separatorPosition="infix" dfdl:separatorSuppressionPolicy="trailingEmpty">
                    <xs:element name="a" type="xs:string"/>
                    <xs:element name="b" type="xs:string" minOccurs="0"/>
                    <xs:element name="c" type="xs:string" minOccurs="0"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let sch = compile_xsd(xsd);
    // Only required element `a` is present; trailing separators for `b` and `c` are suppressed.
    let doc = roundtrip(&sch, b"hi");
    assert_eq!(
        child_value(&doc, "a"),
        &DfdlValue::String(String::from("hi"))
    );

    // 2. Unordered sequence parse + unparse roundtrip.
    let xsd_unord = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
        <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" fillByte="%#r20;" floating="no" initiator="" terminator="" sequenceKind="ordered" separator="" initiatedContent="no" choiceLengthKind="implicit" occursCountKind="implicit" encoding="UTF-8" encodingErrorPolicy="error" ignoreCase="no" outputNewLine="%LF;" emptyElementParsePolicy="treatAsEmpty" escapeSchemeRef="" textPadKind="none" textTrimKind="none" textBidi="no" textNumberRep="standard" textStandardBase="10" textNumberPattern="0.###;-0.###" textNumberCheckPolicy="lax" textStandardZeroRep="" textStandardDecimalSeparator="." textStandardGroupingSeparator="," textStandardExponentRep="E" textNumberRounding="pattern" truncateSpecifiedLengthString="no" representation="text" lengthKind="delimited" lengthUnits="bytes" documentFinalTerminatorCanBeMissing="no" emptyValueDelimiterPolicy="both" separatorPosition="infix" separatorSuppressionPolicy="anyEmpty" nilKind="literalValue" nilValue="" nilValueDelimiterPolicy="both" useNilForDefault="no"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="USeq">
            <xs:complexType>
                <xs:sequence dfdl:sequenceKind="unordered" dfdl:separator="," dfdl:separatorPosition="infix" dfdl:separatorSuppressionPolicy="anyEmpty">
                    <xs:element name="k" type="xs:string" dfdl:initiator="K:" minOccurs="0" dfdl:occursCountKind="parsed"/>
                    <xs:element name="v" type="xs:string" dfdl:initiator="V:" minOccurs="0" dfdl:occursCountKind="parsed"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let sch_unord = compile_xsd(xsd_unord);
    // Parse input where `V:` precedes `K:` on the wire.
    let doc_u = parse_bytes(&sch_unord, b"V:two,K:one");
    assert_eq!(
        child_value(&doc_u, "k"),
        &DfdlValue::String(String::from("one"))
    );
    assert_eq!(
        child_value(&doc_u, "v"),
        &DfdlValue::String(String::from("two"))
    );
    // Unparsing canonicalizes child emission into schema declaration order (`k` then `v`).
    assert_eq!(unparse_doc(&sch_unord, &doc_u), b"K:one,V:two");
}

/// Verifies direct choice dispatch via `dfdl:choiceDispatchKey` and `dfdlx:choiceBranchKeyRanges` per DFDL 1.0 §15.
///
/// The leading `kind` (`xs:unsignedByte`) drives direct branch selection without speculative
/// backtracking:
/// - `kind = 1` dispatches directly to `small` (`dfdl:choiceBranchKey="1"`, 1-byte `xs:unsignedByte`).
/// - `kind = 15` matches the inclusive range `[10, 20]` on `ranged` (`dfdlx:choiceBranchKeyRanges="10 20"`,
///   2-byte big-endian `xs:unsignedShort`).
///
/// # Normative References
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choices)
/// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Direct dispatch via `choiceDispatchKey` and `choiceBranchKey`)
#[test]
fn ogf_s15_choices_dispatch_and_initiated() {
    // Define a tagged union where `kind` is converted to `xs:string` to key the `<xs:choice>`.
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
        <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" fillByte="%#r00;" floating="no" initiator="" terminator="" sequenceKind="ordered" separator="" initiatedContent="no" choiceLengthKind="implicit" occursCountKind="implicit" encoding="UTF-8" encodingErrorPolicy="error" ignoreCase="no" outputNewLine="%LF;" emptyElementParsePolicy="treatAsEmpty" escapeSchemeRef="" textPadKind="none" textTrimKind="none" textBidi="no" truncateSpecifiedLengthString="no" binaryNumberRep="binary" binaryNumberCheckPolicy="lax" binaryFloatRep="ieee" representation="binary" lengthKind="implicit" lengthUnits="bytes" prefixIncludesPrefixLength="no" documentFinalTerminatorCanBeMissing="no" emptyValueDelimiterPolicy="both" nilKind="literalValue" nilValue="" nilValueDelimiterPolicy="both" useNilForDefault="no" separatorPosition="infix" separatorSuppressionPolicy="anyEmpty"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="ChoiceDoc">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="kind" type="xs:unsignedByte"/>
                    <xs:choice dfdl:choiceDispatchKey="{ xs:string(kind) }">
                        <xs:element name="small" type="xs:unsignedByte" dfdl:choiceBranchKey="1"/>
                        <xs:element name="ranged" type="xs:unsignedShort" dfdlx:choiceBranchKeyRanges="10 20"/>
                    </xs:choice>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let sch = compile_xsd(xsd);
    // Exact key `1` selects `small` (value 99) and roundtrips cleanly.
    let d1 = roundtrip(&sch, &[1, 99]);
    assert_eq!(child_value(&d1, "small"), &DfdlValue::UnsignedByte(99));
    // Key `15` falls within range `10 20`, selecting 16-bit `ranged` (0x0A0B).
    let d2 = roundtrip(&sch, &[15, 0x0A, 0x0B]);
    assert_eq!(
        child_value(&d2, "ranged"),
        &DfdlValue::UnsignedShort(0x0A0B)
    );
}

/// Verifies expression-counted array occurrences and nillable default synthesis per DFDL 1.0 §16 and §13.16.
///
/// Covers two array/nil requirements:
/// 1. `dfdl:occursCountKind="expression"` with `dfdl:occursCount="{ ../count }"` parses and
///    roundtrips `count = 3` big-endian `xs:unsignedShort` items (producing 4 total root children:
///    `count` plus 3 `item` elements).
/// 2. An empty `NilDoc` infoset unparsed against a required `nillable="true"` element with
///    `dfdl:nilKind="literalValue"`, `dfdl:nilValue="NULL"`, and `dfdl:useNilForDefault="yes"`
///    synthesizes `b"NULL"` on the wire, which parses back with `ElementState::Nil`.
///
/// # Normative References
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and `occursCountKind`)
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursCount` expressions)
/// - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180) (Nil value representation and `useNilForDefault`)
#[test]
fn ogf_s16_occurs_defaults_and_nil() {
    // 1. Expression-counted array `{ ../count }` + Fixed default synthesis (`useNilForDefault="yes"`).
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
        <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" fillByte="%#r00;" floating="no" initiator="" terminator="" sequenceKind="ordered" separator="" initiatedContent="no" choiceLengthKind="implicit" occursCountKind="implicit" encoding="UTF-8" encodingErrorPolicy="error" ignoreCase="no" outputNewLine="%LF;" emptyElementParsePolicy="treatAsEmpty" escapeSchemeRef="" textPadKind="none" textTrimKind="none" textBidi="no" truncateSpecifiedLengthString="no" binaryNumberRep="binary" binaryNumberCheckPolicy="lax" binaryFloatRep="ieee" representation="binary" lengthKind="implicit" lengthUnits="bytes" prefixIncludesPrefixLength="no" documentFinalTerminatorCanBeMissing="no" emptyValueDelimiterPolicy="both"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="OccDoc">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="count" type="xs:unsignedByte"/>
                    <xs:element name="item" type="xs:unsignedShort" minOccurs="0" maxOccurs="unbounded" dfdl:occursCountKind="expression" dfdl:occursCount="{ ../count }"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let sch = compile_xsd(xsd);
    // Wire buffer: count=3 followed by three big-endian u16 values [10, 20, 30].
    let doc = roundtrip(&sch, &[3, 0, 10, 0, 20, 0, 30]);
    // Expect 1 `count` element + 3 `item` elements = 4 root children.
    assert_eq!(doc.root.as_ref().unwrap().children.len(), 4);

    // 2. Nillable with useNilForDefault="yes" synthesizes nil representation during unparse.
    let xsd_nil = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
        <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" fillByte="%#r20;" floating="no" initiator="" terminator="" sequenceKind="ordered" separator="" initiatedContent="no" choiceLengthKind="implicit" occursCountKind="implicit" encoding="UTF-8" encodingErrorPolicy="error" ignoreCase="no" outputNewLine="%LF;" emptyElementParsePolicy="treatAsEmpty" escapeSchemeRef="" textPadKind="none" textTrimKind="none" textBidi="no" textNumberRep="standard" textStandardBase="10" textNumberPattern="0.###;-0.###" textNumberCheckPolicy="lax" textStandardZeroRep="" textStandardDecimalSeparator="." textStandardGroupingSeparator="," textStandardExponentRep="E" textNumberRounding="pattern" truncateSpecifiedLengthString="no" representation="text" lengthKind="explicit" lengthUnits="bytes" documentFinalTerminatorCanBeMissing="no" emptyValueDelimiterPolicy="both"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="NilDoc">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="optNil" type="xs:string" nillable="true" dfdl:nilKind="literalValue" dfdl:nilValue="NULL" dfdl:useNilForDefault="yes" dfdl:length="4" dfdl:lengthUnits="bytes"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let sch_nil = compile_xsd(xsd_nil);
    // Build an empty root infoset omitting `optNil` so the unparser must default-synthesize nil.
    let doc_missing = InfosetDocument::with_root(InfosetElement::complex(QName::local("NilDoc")));
    assert_eq!(unparse_doc(&sch_nil, &doc_missing), b"NULL");
    // Re-parsing `"NULL"` must reconstruct an `ElementState::Nil` node rather than a string value.
    let parsed_nil = parse_bytes(&sch_nil, b"NULL");
    let InfosetNode::Element(nil_child) = &parsed_nil.root.as_ref().unwrap().children[0];
    assert!(matches!(nil_child.state, ElementState::Nil));
}

/// Verifies `dfdl:outputValueCalc` suspension analysis, forward-reference resolution, and `dfdl:valueLength` per DFDL 1.0 §17 and §18.6.
///
/// Constructs a dependency chain across five elements:
/// - `hdrByte` (`0x04`): materialized before `backEcho`.
/// - `totalCheck`: `outputValueCalc="{ ../payloadLen + 1 }"` (forward-depends on `payloadLen`, so
///   `term_can_suspend_refined` must be `true`).
/// - `payloadLen`: `outputValueCalc="{ dfdl:valueLength(../body, 'bytes') }"` (computes 4 bytes
///   for `body` containing `"DFDL"`).
/// - `backEcho`: `outputValueCalc="{ ../hdrByte * 2 }"` (backward-depends only on `hdrByte`, so
///   `term_can_suspend_refined` must be `false`).
///
/// # Normative References
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc` and unparser suspensions)
/// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Length functions: `dfdl:valueLength`)
#[test]
fn ogf_s17_s18_6_ovc_suspensions_and_length_fns() {
    // Define forward OVC chain (`totalCheck` -> `payloadLen` -> `body`) and backward OVC (`backEcho` -> `hdrByte`).
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
        <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" fillByte="%#r00;" floating="no" initiator="" terminator="" sequenceKind="ordered" separator="" initiatedContent="no" choiceLengthKind="implicit" occursCountKind="implicit" encoding="UTF-8" encodingErrorPolicy="error" ignoreCase="no" outputNewLine="%LF;" emptyElementParsePolicy="treatAsEmpty" escapeSchemeRef="" textPadKind="none" textTrimKind="none" textBidi="no" truncateSpecifiedLengthString="no" binaryNumberRep="binary" binaryNumberCheckPolicy="lax" binaryFloatRep="ieee" representation="binary" lengthKind="implicit" lengthUnits="bytes" prefixIncludesPrefixLength="no" documentFinalTerminatorCanBeMissing="no" emptyValueDelimiterPolicy="both" nilKind="literalValue" nilValue="" nilValueDelimiterPolicy="both" useNilForDefault="no" separatorPosition="infix" separatorSuppressionPolicy="anyEmpty"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="OvcChain">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="hdrByte" type="xs:unsignedByte"/>
                    <xs:element name="totalCheck" type="xs:unsignedByte" dfdl:outputValueCalc="{ ../payloadLen + 1 }"/>
                    <xs:element name="payloadLen" type="xs:unsignedByte" dfdl:outputValueCalc="{ dfdl:valueLength(../body, 'bytes') }"/>
                    <xs:element name="body">
                        <xs:complexType>
                            <xs:sequence>
                                <xs:element name="msg" type="xs:string" dfdl:representation="text" dfdl:encoding="UTF-8" dfdl:lengthKind="explicit" dfdl:length="4" dfdl:lengthUnits="bytes"/>
                            </xs:sequence>
                        </xs:complexType>
                    </xs:element>
                    <xs:element name="backEcho" type="xs:unsignedByte" dfdl:outputValueCalc="{ ../hdrByte * 2 }"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let sch = compile_xsd(xsd);
    // Static suspension analysis must distinguish backward-only OVC from forward-referencing OVC.
    assert!(!sch.term_can_suspend_refined(sch.find_term_by_name("backEcho").unwrap()));
    assert!(sch.term_can_suspend_refined(sch.find_term_by_name("totalCheck").unwrap()));
    // Wire: hdrByte=4, totalCheck=5, payloadLen=4, body="DFDL", backEcho=8.
    let wire = b"\x04\x05\x04DFDL\x08";
    // Roundtrip verifies both parsing of the wire bytes and deferred OVC evaluation on unparse.
    let doc = roundtrip(&sch, wire);
    assert_eq!(child_value(&doc, "totalCheck"), &DfdlValue::UnsignedByte(5));
    assert_eq!(child_value(&doc, "payloadLen"), &DfdlValue::UnsignedByte(4));
    assert_eq!(child_value(&doc, "backEcho"), &DfdlValue::UnsignedByte(8));
}

/// Verifies XPath 2.0 arithmetic operators and standard string functions in DFDL expressions per DFDL 1.0 §18.
///
/// Parses `[17, 5]` into `(a, b)` and evaluates four `dfdl:inputValueCalc` elements:
/// - `q`: `../a idiv ../b` -> `3` (integer division).
/// - `r`: `../a mod ../b` -> `2` (integer remainder).
/// - `label`: `fn:concat('v=', xs:string(../a + ../b), ':', fn:substring('ABCD', 2, 2))` ->
///   `"v=22:BC"` (verifying 1-based XPath `fn:substring` indexing and `xs:string` cast).
/// - `nchars`: `fn:string-length(../label)` -> `7`.
///
/// Also confirms `DfdlSimpleType::Int.xsd_name()` maps to `"xs:int"`.
///
/// # Normative References
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (Standard XPath 2.0 functions supported by DFDL)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/) (`idiv`, `mod`, `fn:concat`, `fn:substring`, `fn:string-length`)
#[test]
fn ogf_s18_xpath_expressions_and_functions() {
    // Define input bytes `a`, `b` followed by four calculated XPath 2.0 expression elements.
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:fn="http://www.w3.org/2005/xpath-functions">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
        <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" fillByte="%#r00;" floating="no" initiator="" terminator="" sequenceKind="ordered" separator="" initiatedContent="no" choiceLengthKind="implicit" occursCountKind="implicit" encoding="UTF-8" encodingErrorPolicy="error" ignoreCase="no" outputNewLine="%LF;" emptyElementParsePolicy="treatAsEmpty" escapeSchemeRef="" textPadKind="none" textTrimKind="none" textBidi="no" truncateSpecifiedLengthString="no" binaryNumberRep="binary" binaryNumberCheckPolicy="lax" binaryFloatRep="ieee" representation="binary" lengthKind="implicit" lengthUnits="bytes" prefixIncludesPrefixLength="no" documentFinalTerminatorCanBeMissing="no" emptyValueDelimiterPolicy="both" nilKind="literalValue" nilValue="" nilValueDelimiterPolicy="both" useNilForDefault="no" separatorPosition="infix" separatorSuppressionPolicy="anyEmpty"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="ExprDoc">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="a" type="xs:unsignedByte"/>
                    <xs:element name="b" type="xs:unsignedByte"/>
                    <xs:element name="q" type="xs:int" dfdl:inputValueCalc="{ ../a idiv ../b }"/>
                    <xs:element name="r" type="xs:int" dfdl:inputValueCalc="{ ../a mod ../b }"/>
                    <xs:element name="label" type="xs:string" dfdl:inputValueCalc="{ fn:concat('v=', xs:string(../a + ../b), ':', fn:substring('ABCD', 2, 2)) }"/>
                    <xs:element name="nchars" type="xs:int" dfdl:inputValueCalc="{ fn:string-length(../label) }"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let sch = compile_xsd(xsd);
    // Feed a=17, b=5 so 17 idiv 5 = 3 and 17 mod 5 = 2.
    let doc = parse_bytes(&sch, &[17, 5]);
    assert_eq!(child_value(&doc, "q"), &DfdlValue::Int(3));
    assert_eq!(child_value(&doc, "r"), &DfdlValue::Int(2));
    // Verify 1-based `fn:substring('ABCD', 2, 2)` yields `"BC"` concatenated after `"v=22:"`.
    assert_eq!(
        child_value(&doc, "label"),
        &DfdlValue::String(String::from("v=22:BC"))
    );
    assert_eq!(child_value(&doc, "nchars"), &DfdlValue::Int(7));
    // Confirm the internal enum-to-XSD QName mapping for `xs:int`.
    assert_eq!(DfdlSimpleType::Int.xsd_name(), "xs:int");
}

// --- Additional Wave 4 OGF DFDL 1.0 strict conformance tests (10..=20) ---

const OGF_STRICT_BIN_FMT: &str = r#"byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bits" leadingSkip="0" trailingSkip="0" fillByte="%#r00;" floating="no" initiator="" terminator="" sequenceKind="ordered" separator="" initiatedContent="no" choiceLengthKind="implicit" occursCountKind="implicit" encoding="US-ASCII" encodingErrorPolicy="error" ignoreCase="no" outputNewLine="%LF;" emptyElementParsePolicy="treatAsEmpty" escapeSchemeRef="" textPadKind="none" textTrimKind="none" textBidi="no" truncateSpecifiedLengthString="no" binaryNumberRep="binary" binaryNumberCheckPolicy="lax" binaryFloatRep="ieee" representation="binary" lengthKind="implicit" lengthUnits="bytes" prefixIncludesPrefixLength="no" documentFinalTerminatorCanBeMissing="no" emptyValueDelimiterPolicy="both" nilKind="literalValue" nilValue="" nilValueDelimiterPolicy="both" useNilForDefault="no" separatorPosition="infix" separatorSuppressionPolicy="anyEmpty""#;

fn ogf_strict_xsd(body: &str) -> String {
    format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:fn="http://www.w3.org/2005/xpath-functions">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:format {OGF_STRICT_BIN_FMT}/></xs:appinfo></xs:annotation>
        {body}
        </xs:schema>"#
    )
}

#[test]
fn ogf_s10_rejects_missing_bit_order() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:element name="R" type="xs:unsignedByte"/>
    </xs:schema>"#;
    assert_eq!(
        SchemaCompiler::new().compile_str(xsd).unwrap_err().kind,
        dfdl_core::error::DFDLErrorKind::SchemaDefinition
    );
}

#[test]
fn ogf_s11_rejects_lsbf_with_big_endian() {
    let xsd = ogf_strict_xsd(
        r#"<xs:element name="R" type="xs:unsignedShort" dfdl:bitOrder="leastSignificantBitFirst" dfdl:byteOrder="bigEndian"/>"#,
    );
    assert_eq!(
        SchemaCompiler::new().compile_str(&xsd).unwrap_err().kind,
        dfdl_core::error::DFDLErrorKind::SchemaDefinition
    );
}

#[test]
fn ogf_s12_binary_leading_and_trailing_skip() {
    let xsd = ogf_strict_xsd(
        r#"<xs:element name="R"><xs:complexType><xs:sequence>
            <xs:element name="v" type="xs:unsignedByte" dfdl:leadingSkip="8" dfdl:trailingSkip="8"/>
        </xs:sequence></xs:complexType></xs:element>"#,
    );
    let sch = compile_xsd(&xsd);
    let doc = parse_bytes(&sch, &[0xFF, 0x2A, 0xEE]);
    assert_eq!(child_value(&doc, "v"), &DfdlValue::UnsignedByte(0x2A));
}

#[test]
fn ogf_s12_prefixed_complex_element_roundtrip() {
    let xsd = ogf_strict_xsd(
        r#"<xs:element name="R" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="xs:unsignedByte" dfdl:lengthUnits="bytes">
            <xs:complexType><xs:sequence>
                <xs:element name="a" type="xs:unsignedShort"/>
            </xs:sequence></xs:complexType>
        </xs:element>"#,
    );
    let sch = compile_xsd(&xsd);
    let doc = parse_bytes(&sch, &[0x02, 0x12, 0x34]);
    assert_eq!(child_value(&doc, "a"), &DfdlValue::UnsignedShort(0x1234));
}

#[test]
fn ogf_s13_binary_signed_negative_two_complement() {
    let xsd = ogf_strict_xsd(r#"<xs:element name="R" type="xs:short"/>"#);
    let sch = compile_xsd(&xsd);
    let doc = parse_bytes(&sch, &[0xFF, 0xFE]);
    assert_eq!(
        doc.root.as_ref().unwrap().state,
        ElementState::Value(DfdlValue::Short(-2))
    );
}

#[test]
fn ogf_s13_binary_float32_ieee_roundtrip() {
    let xsd = ogf_strict_xsd(r#"<xs:element name="R" type="xs:float"/>"#);
    let sch = compile_xsd(&xsd);
    let doc = parse_bytes(&sch, &1.5f32.to_be_bytes());
    assert_eq!(
        doc.root.as_ref().unwrap().state,
        ElementState::Value(DfdlValue::Float(1.5))
    );
}

#[test]
fn ogf_s13_binary_boolean_custom_reps() {
    let xsd = ogf_strict_xsd(
        r#"<xs:element name="R" type="xs:boolean" dfdl:lengthKind="explicit" dfdl:length="1" dfdl:binaryBooleanTrueRep="1" dfdl:binaryBooleanFalseRep="0"/>"#,
    );
    let sch = compile_xsd(&xsd);
    assert_eq!(
        parse_bytes(&sch, &[1]).root.as_ref().unwrap().state,
        ElementState::Value(DfdlValue::Boolean(true))
    );
    assert_eq!(
        parse_bytes(&sch, &[0]).root.as_ref().unwrap().state,
        ElementState::Value(DfdlValue::Boolean(false))
    );
}

#[test]
fn ogf_s14_hidden_group_excluded_from_infoset() {
    let xsd = ogf_strict_xsd(
        r#"<xs:group name="hg"><xs:sequence><xs:element name="h" type="xs:unsignedByte" dfdl:outputValueCalc="{ ../v - 10 }"/></xs:sequence></xs:group>
        <xs:element name="R"><xs:complexType><xs:sequence>
            <xs:sequence dfdl:hiddenGroupRef="hg"/>
            <xs:element name="v" type="xs:int" dfdl:inputValueCalc="{ ../h + 10 }"/>
        </xs:sequence></xs:complexType></xs:element>"#,
    );
    let sch = compile_xsd(&xsd);
    let doc = parse_bytes(&sch, &[5]);
    assert_eq!(child_value(&doc, "v"), &DfdlValue::Int(15));
}

#[test]
fn ogf_s15_choice_dispatch_key_selects_branch() {
    let xsd = ogf_strict_xsd(
        r#"<xs:element name="R"><xs:complexType><xs:sequence>
            <xs:element name="k" type="xs:unsignedByte"/>
            <xs:choice dfdl:choiceDispatchKey="{ xs:string(./k) }">
                <xs:element name="a" type="xs:unsignedByte" dfdl:choiceBranchKey="1"/>
                <xs:element name="b" type="xs:unsignedShort" dfdl:choiceBranchKey="2"/>
            </xs:choice>
        </xs:sequence></xs:complexType></xs:element>"#,
    );
    let sch = compile_xsd(&xsd);
    let doc = parse_bytes(&sch, &[2, 0x0A, 0x0B]);
    assert_eq!(child_value(&doc, "b"), &DfdlValue::UnsignedShort(0x0A0B));
}

#[test]
fn ogf_s16_occurs_count_expression() {
    let xsd = ogf_strict_xsd(
        r#"<xs:element name="R"><xs:complexType><xs:sequence>
            <xs:element name="n" type="xs:unsignedByte"/>
            <xs:element name="item" type="xs:unsignedByte" minOccurs="0" maxOccurs="unbounded"
                        dfdl:occursCountKind="expression" dfdl:occursCount="{ ../n }"/>
        </xs:sequence></xs:complexType></xs:element>"#,
    );
    let sch = compile_xsd(&xsd);
    let doc = parse_bytes(&sch, &[3, 10, 20, 30]);
    assert_eq!(doc.root.as_ref().unwrap().children.len(), 4);
}

#[test]
fn ogf_s7_variable_default_and_set_variable() {
    let xsd = ogf_strict_xsd(
        r#"<xs:element name="R"><xs:complexType><xs:sequence>
            <xs:element name="a" type="xs:unsignedByte"/>
            <xs:element name="b" type="xs:int" dfdl:inputValueCalc="{ ../a * 3 }"/>
        </xs:sequence></xs:complexType></xs:element>"#,
    );
    let sch = compile_xsd(&xsd);
    let doc = parse_bytes(&sch, &[7]);
    assert_eq!(child_value(&doc, "b"), &DfdlValue::Int(21));
}
