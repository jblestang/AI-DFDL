//! Differential parity and native-execution tests for `JitLinearCodec` (`LinearBytecodePlan` JIT).

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use dfdl_benchmark::data::{TEST_FILE_01_DAT, TEST_MSG_01_DAT};
use dfdl_benchmark::{compile_faketdl_schema, parse_faketdl, unparse_faketdl};
use dfdl_core::infoset::InfosetArena;
use dfdl_jit::JitLinearCodec;
use dfdl_schema::SchemaCompiler;

const ARRAY_U32_X64_XSD: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <xs:annotation>
        <xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                         initiator="" terminator="" separator="" fillByte="%#r00;"
                         sequenceKind="ordered" initiatedContent="no" floating="no"
                         encoding="US-ASCII" encodingErrorPolicy="error" ignoreCase="no"
                         outputNewLine="%LF;" textBidi="no" textPadKind="none" textTrimKind="none"
                         truncateSpecifiedLengthString="no" escapeSchemeRef=""
                         lengthUnits="bytes" binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                         binaryFloatRep="ieee" binaryBooleanFalseRep="0" binaryBooleanTrueRep="1"
                         calendarCheckPolicy="strict" calendarTimeZone="UTC"
                         calendarFirstDayOfWeek="Sunday" calendarDaysInFirstWeek="4"
                         calendarLanguage="en" calendarCenturyStart="53"
                         calendarObserveDST="yes"
                         lengthKind="implicit"/>
        </xs:appinfo>
    </xs:annotation>
    <xs:element name="vec64">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="item" type="xs:unsignedInt" minOccurs="64" maxOccurs="64"
                            dfdl:occursCountKind="fixed"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

#[test]
fn test_jit_linear_w1_faketdl_track_no_fallback_parity() {
    let schema = compile_faketdl_schema("fakeTDL").expect("compile fakeTDL");
    let codec = JitLinearCodec::compile(&schema).expect("JIT compile fakeTDL");

    assert!(!codec.parse_machine_code().is_empty());
    assert!(!codec.unparse_machine_code().is_empty());

    let ref_doc = parse_faketdl(&schema, TEST_MSG_01_DAT).expect("ref parse");
    let ref_bytes = unparse_faketdl(&schema, &ref_doc).expect("ref unparse");
    assert_eq!(ref_bytes.as_slice(), TEST_MSG_01_DAT);

    let mut arena = InfosetArena::with_capacity(64, 512);
    let out = codec
        .try_parse_jit_only(TEST_MSG_01_DAT, &mut arena)
        .expect("W1 fakeTDL Track must execute natively in JIT without fallback");
    assert_eq!(out.consumed_bytes, TEST_MSG_01_DAT.len());

    let jit_doc = arena.to_document().expect("arena to_document");
    assert_eq!(jit_doc, ref_doc);

    let mut wire = Vec::with_capacity(128);
    let written = codec
        .try_unparse_jit_only(&arena, &mut wire)
        .expect("W1 fakeTDL Track unparse must execute natively in JIT without fallback");
    assert_eq!(written, TEST_MSG_01_DAT.len());
    assert_eq!(wire.as_slice(), TEST_MSG_01_DAT);
}

#[test]
fn test_jit_linear_w2a_faketdl_file_no_fallback_parity() {
    let schema = compile_faketdl_schema("fakeTDLFile").expect("compile fakeTDLFile");
    let codec = JitLinearCodec::compile(&schema).expect("JIT compile fakeTDLFile");

    let ref_doc = parse_faketdl(&schema, TEST_FILE_01_DAT).expect("ref parse");
    let ref_bytes = unparse_faketdl(&schema, &ref_doc).expect("ref unparse");
    assert_eq!(ref_bytes.as_slice(), TEST_FILE_01_DAT);

    let mut arena = InfosetArena::with_capacity(256, 2048);
    let out = codec
        .try_parse_jit_only(TEST_FILE_01_DAT, &mut arena)
        .expect(
            "W2a fakeTDLFile (Track+Identity+Ack) must execute natively in JIT without fallback",
        );
    assert_eq!(out.consumed_bytes, TEST_FILE_01_DAT.len());

    let jit_doc = arena.to_document().expect("arena to_document");
    assert_eq!(jit_doc, ref_doc);

    let mut wire = Vec::with_capacity(256);
    let written = codec
        .try_unparse_jit_only(&arena, &mut wire)
        .expect("W2a fakeTDLFile unparse must execute natively in JIT without fallback");
    assert_eq!(written, TEST_FILE_01_DAT.len());
    assert_eq!(wire.as_slice(), TEST_FILE_01_DAT);
}

#[test]
fn test_jit_linear_w2b_u32x64_direct_root_no_fallback_parity() {
    let schema = SchemaCompiler::new()
        .compile_str(ARRAY_U32_X64_XSD)
        .expect("compile vec64");
    let codec = JitLinearCodec::compile(&schema).expect("JIT compile vec64");

    let mut payload = [0u8; 256];
    for i in 0u32..64 {
        let off = (i as usize) * 4;
        payload[off..off + 4]
            .copy_from_slice(&(i.wrapping_mul(0x0102_0304).wrapping_add(7)).to_be_bytes());
    }

    let ref_doc = parse_faketdl(&schema, &payload).expect("ref parse vec64");

    let mut arena = InfosetArena::with_capacity(128, 64);
    let out = codec
        .try_parse_jit_only(&payload, &mut arena)
        .expect("W2b u32x64 must execute natively in JIT without fallback");
    assert_eq!(out.consumed_bytes, payload.len());
    assert_eq!(out.written_nodes, 65);
    assert_eq!(arena.to_document().expect("to_document"), ref_doc);

    let mut wire = Vec::with_capacity(256);
    let written = codec
        .try_unparse_jit_only(&arena, &mut wire)
        .expect("W2b u32x64 unparse must execute natively in JIT without fallback");
    assert_eq!(written, payload.len());
    assert_eq!(wire.as_slice(), &payload);
}

#[test]
fn test_jit_linear_fallback_on_errors_and_locations() {
    let schema = compile_faketdl_schema("fakeTDL").expect("compile fakeTDL");
    let codec = JitLinearCodec::compile(&schema).expect("JIT compile fakeTDL");

    // Truncated input falls back cleanly to parser error.
    let mut arena = InfosetArena::with_capacity(64, 512);
    assert!(codec
        .try_parse_jit_only(&TEST_MSG_01_DAT[..12], &mut arena)
        .is_none());
    assert!(codec
        .parse_into_arena(&schema, &TEST_MSG_01_DAT[..12], &mut arena)
        .is_err());

    // Invalid BCD nibble triggers bailout and produces exact parser error.
    let mut bad_bcd = TEST_MSG_01_DAT.to_vec();
    bad_bcd[6] = 0xFA;
    assert!(codec.try_parse_jit_only(&bad_bcd, &mut arena).is_none());
    assert!(codec
        .parse_into_arena(&schema, &bad_bcd, &mut arena)
        .is_err());

    // Location-tracking mode bypasses JIT and preserves location metadata.
    arena.set_track_locations(true);
    assert!(codec
        .try_parse_jit_only(TEST_MSG_01_DAT, &mut arena)
        .is_none());
    codec
        .parse_into_arena(&schema, TEST_MSG_01_DAT, &mut arena)
        .expect("fallback parse with locations");
    assert!(arena.node_location(arena.root().unwrap()).is_some());
}

const ALL_SCALARS_XSD: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <xs:annotation>
        <xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                         initiator="" terminator="" separator="" fillByte="%#r00;"
                         sequenceKind="ordered" initiatedContent="no" floating="no"
                         encoding="US-ASCII" encodingErrorPolicy="error" ignoreCase="no"
                         outputNewLine="%LF;" textBidi="no" textPadKind="none" textTrimKind="none"
                         truncateSpecifiedLengthString="no" escapeSchemeRef=""
                         lengthUnits="bytes" binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                         binaryFloatRep="ieee" binaryBooleanFalseRep="0" binaryBooleanTrueRep="1"
                         calendarCheckPolicy="strict" calendarTimeZone="UTC"
                         calendarFirstDayOfWeek="Sunday" calendarDaysInFirstWeek="4"
                         calendarLanguage="en" calendarCenturyStart="53"
                         calendarObserveDST="yes"
                         lengthKind="implicit"/>
        </xs:appinfo>
    </xs:annotation>
    <xs:element name="allScalars">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="u8v" type="xs:unsignedByte"/>
                <xs:element name="i8v" type="xs:byte"/>
                <xs:element name="u16be" type="xs:unsignedShort" dfdl:byteOrder="bigEndian"/>
                <xs:element name="u16le" type="xs:unsignedShort" dfdl:byteOrder="littleEndian"/>
                <xs:element name="i16be" type="xs:short" dfdl:byteOrder="bigEndian"/>
                <xs:element name="i16le" type="xs:short" dfdl:byteOrder="littleEndian"/>
                <xs:element name="u32be" type="xs:unsignedInt" dfdl:byteOrder="bigEndian"/>
                <xs:element name="u32le" type="xs:unsignedInt" dfdl:byteOrder="littleEndian"/>
                <xs:element name="i32be" type="xs:int" dfdl:byteOrder="bigEndian"/>
                <xs:element name="i32le" type="xs:int" dfdl:byteOrder="littleEndian"/>
                <xs:element name="u64be" type="xs:unsignedLong" dfdl:byteOrder="bigEndian"/>
                <xs:element name="u64le" type="xs:unsignedLong" dfdl:byteOrder="littleEndian"/>
                <xs:element name="i64be" type="xs:long" dfdl:byteOrder="bigEndian"/>
                <xs:element name="i64le" type="xs:long" dfdl:byteOrder="littleEndian"/>
                <xs:element name="f32be" type="xs:float" dfdl:byteOrder="bigEndian"/>
                <xs:element name="f32le" type="xs:float" dfdl:byteOrder="littleEndian"/>
                <xs:element name="f64be" type="xs:double" dfdl:byteOrder="bigEndian"/>
                <xs:element name="f64le" type="xs:double" dfdl:byteOrder="littleEndian"/>
                <xs:element name="flag" type="xs:boolean" dfdl:lengthKind="explicit" dfdl:length="1"/>
                <xs:element name="plain" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="4"/>
                <xs:element name="trimmed" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="4"
                            dfdl:textTrimKind="padChar" dfdl:textPadKind="padChar"
                            dfdl:textStringPadCharacter="%SP;" dfdl:textStringJustification="left"/>
                <xs:element name="t24" type="xs:time" dfdl:calendarPatternKind="explicit"
                            dfdl:calendarPattern="HHmmss" dfdl:binaryCalendarRep="bcd"
                            dfdl:lengthKind="explicit" dfdl:length="3"/>
                <xs:element name="t12" type="xs:time" dfdl:calendarPatternKind="explicit"
                            dfdl:calendarPattern="hhmmss" dfdl:binaryCalendarRep="bcd"
                            dfdl:lengthKind="explicit" dfdl:length="3"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

#[test]
fn test_jit_linear_all_aligned_scalars_and_non_contiguous_fallback() {
    let schema = SchemaCompiler::new()
        .compile_str(ALL_SCALARS_XSD)
        .expect("compile allScalars");
    let codec = JitLinearCodec::compile(&schema).expect("JIT compile allScalars");

    let mut payload = Vec::new();
    payload.push(0xFEu8);
    payload.push((-7i8) as u8);
    payload.extend_from_slice(&0x1234u16.to_be_bytes());
    payload.extend_from_slice(&0x5678u16.to_le_bytes());
    payload.extend_from_slice(&(-1234i16).to_be_bytes());
    payload.extend_from_slice(&(-5678i16).to_le_bytes());
    payload.extend_from_slice(&0x1122_3344u32.to_be_bytes());
    payload.extend_from_slice(&0x5566_7788u32.to_le_bytes());
    payload.extend_from_slice(&(-123_456i32).to_be_bytes());
    payload.extend_from_slice(&(-654_321i32).to_le_bytes());
    payload.extend_from_slice(&0x0102_0304_0506_0708u64.to_be_bytes());
    payload.extend_from_slice(&0x1112_1314_1516_1718u64.to_le_bytes());
    payload.extend_from_slice(&(-9_876_543_210i64).to_be_bytes());
    payload.extend_from_slice(&(-1_234_567_890i64).to_le_bytes());
    payload.extend_from_slice(&1.5f32.to_be_bytes());
    payload.extend_from_slice(&(-2.25f32).to_le_bytes());
    payload.extend_from_slice(&3.125f64.to_be_bytes());
    payload.extend_from_slice(&(-6.5f64).to_le_bytes());
    payload.push(1u8);
    payload.extend_from_slice(b"ABCD");
    payload.extend_from_slice(b"HI  ");
    payload.extend_from_slice(&[0x23, 0x45, 0x59]); // 23:45:59 (HHmmss)
    payload.extend_from_slice(&[0x12, 0x30, 0x15]); // 12:30:15 -> 00:30:15 (hhmmss)

    let ref_doc = parse_faketdl(&schema, &payload).expect("ref parse allScalars");
    let mut arena = InfosetArena::with_capacity(64, 128);
    let out = codec
        .try_parse_jit_only(&payload, &mut arena)
        .expect("allScalars must execute natively in JIT");
    assert_eq!(out.consumed_bytes, payload.len());
    assert_eq!(arena.to_document().expect("to_document"), ref_doc);

    let mut wire = Vec::with_capacity(128);
    let written = codec
        .try_unparse_jit_only(&arena, &mut wire)
        .expect("allScalars unparse must execute natively in JIT");
    assert_eq!(written, payload.len());
    assert_eq!(wire, payload);

    // Non-contiguous arena (built via `ingest_document` or unbound QNames) falls back cleanly.
    let mut unbound = InfosetArena::new();
    unbound.ingest_document(&ref_doc).expect("ingest");
    assert!(codec.try_unparse_jit_only(&unbound, &mut wire).is_none());
    codec
        .unparse_arena(&schema, &unbound, &mut wire)
        .expect("fallback unparse");
    assert_eq!(wire, payload);
}
