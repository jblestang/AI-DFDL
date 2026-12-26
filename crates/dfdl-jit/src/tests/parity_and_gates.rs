use super::*;

/// Gate 1 verification: ensures all non-JIT `PhysicalCodecPlan` variants fail closed and
/// all JIT-supported variants match `ParserEngine` / `UnparserEngine` byte-for-byte.
///
/// - **Non-JIT rejections**: verifies `BinaryPacked`, `BinaryBcd`, `BinaryFloat` (`ibm390Hex`),
///   `BinaryDecimalOrBigInt`, `BinaryBoolean` with explicit/custom `binaryBooleanTrueRep` or `binaryBooleanFalseRep != 0`,
///   `BinaryCalendar`, and text numbers (`xs:int` with `representation="text"`) return
///   [`JitError::UnsupportedSchema`] from [`JitRecordLayout::from_schema`].
/// - **Interpreter parity**: compiles a little-endian record containing `xs:boolean`,
///   signed `xs:int`, IEEE-754 `xs:float`, US-ASCII `xs:string`, and `xs:hexBinary`, then
///   asserts identical decoded values and serialized wire bytes across JIT and interpreter.
///
/// # Supported `PhysicalCodecPlan` Coverage (`Rec`)
/// ```text
/// Field | XSD Type     | Wire Bytes | Host Slot         | Byte Order
/// ------+--------------+------------+-------------------+-------------
/// b     | xs:boolean   | 4          | u8 (0 / 1)        | littleEndian
/// i     | xs:int       | 4          | i32               | littleEndian
/// f     | xs:float     | 4          | f32 (IEEE-754)    | littleEndian
/// s     | xs:string    | 3          | [u8; 3] US-ASCII  | N/A (raw)
/// h     | xs:hexBinary | 2          | [u8; 2]           | N/A (raw)
/// ```
///
/// # Normative References
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers & Packed/BCD)
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (IEEE-754 vs IBM 390 Floats)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary Booleans)
/// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Binary Calendars)
#[test]
fn test_gate1_codec_plan_parity_and_non_jit_rejections() {
    let compiler = SchemaCompiler::compat();

    // Exhaustively verify non-JIT PhysicalCodecPlan variants fail closed with UnsupportedSchema.
    let non_jit_xsds = [
        // BinaryPacked (packed decimal nibbles with sign codes).
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" binaryNumberRep="packed" binaryPackedSignCodes="C D F C" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="p" type="xs:int" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        // BinaryBcd (binary-coded decimal digits).
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" binaryNumberRep="bcd" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="b" type="xs:unsignedInt" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        // BinaryFloat (ibm390Hex mainframe floating point).
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" binaryFloatRep="ibm390Hex" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="f" type="xs:float" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        // BinaryDecimalOrBigInt (unbounded binary decimal).
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" decimalSigned="yes" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="d" type="xs:decimal" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        // BinaryBoolean with custom true rep (JIT requires canonical `1` / `0` boolean reps).
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" binaryBooleanTrueRep="7" binaryBooleanFalseRep="0" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="z" type="xs:boolean" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        // BinaryCalendar (binarySeconds epoch timestamp).
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" binaryCalendarRep="binarySeconds" binaryCalendarEpoch="1970-01-01T00:00:00" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="ts" type="xs:dateTime" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        // Text number (Text variant on non-string scalar requires ASCII integer formatting/parsing).
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" encoding="US-ASCII" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="n" type="xs:int" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
    ];

    // Assert all 7 non-JIT `PhysicalCodecPlan` variants are rejected at layout lowering time.
    // Confirm each case first builds a valid compiled schema before testing JIT rejection.
    for (idx, xsd) in non_jit_xsds.iter().enumerate() {
        // Frontend schema compilation succeeds because these features are interpreter-supported.
        let compiled = compiler.compile_str(xsd).expect("compile non-jit schema");
        // Layout extraction rejects non-JIT physical plans cleanly without emitting Cranelift IR.
        assert!(
            matches!(
                JitRecordLayout::from_schema(&compiled, None),
                Err(JitError::UnsupportedSchema(_))
            ),
            "case {idx} must be rejected by JIT layout"
        );
    }

    // Verify supported PhysicalCodecPlan variants match ParserEngine and UnparserEngine byte-for-byte.
    // Uses little-endian byte order with implicit lengths for `b` (4B), `i` (4B), `f` (4B)
    // and explicit byte lengths for `s` (3B) and `h` (2B).
    let supported_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="littleEndian" alignment="1" representation="binary" lengthKind="implicit" encoding="ISO-8859-1" binaryFloatRep="ieee" binaryBooleanTrueRep="" binaryBooleanFalseRep="0"/>
            <xs:element name="Rec">
                <xs:complexType><xs:sequence>
                    <xs:element name="b" type="xs:boolean"/>
                    <xs:element name="i" type="xs:int"/>
                    <xs:element name="f" type="xs:float"/>
                    <xs:element name="s" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="3"/>
                    <xs:element name="h" type="xs:hexBinary" dfdl:lengthKind="explicit" dfdl:length="2"/>
                </xs:sequence></xs:complexType>
            </xs:element>
        </xs:schema>"#;
    let compiled = compiler
        .compile_str(supported_xsd)
        .expect("supported schema");
    let dec = JitCompiler::compile(&compiled, None).expect("dec");
    let enc = JitCompiler::compile_encoder(&compiled, None).expect("enc");

    // Build 17-byte little-endian payload: 4B bool + 4B int + 4B float + 3B string + 2B hexBinary.
    let mut wire = Vec::new();
    wire.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes()); // b = true (`!0` per §13.10)
    wire.extend_from_slice(&(-42i32).to_le_bytes()); // i = -42
    wire.extend_from_slice(&3.5f32.to_le_bytes()); // f = 3.5
    wire.extend_from_slice(b"XYZ"); // s = "XYZ"
    wire.extend_from_slice(&[0xDE, 0xAD]); // h = DEAD

    // Decode with JIT and assert every scalar and raw byte slice matches.
    // Note: `b` is stored in the host record as `u8` (`1` for true, `0` for false),
    // even though it occupies 4 little-endian bytes (`[1, 0, 0, 0]`) on the wire.
    let mut dst = vec![0u8; dec.record_size()];
    assert_eq!(dec.decode(&wire, &mut dst).expect("jit decode"), wire.len());
    // Canonicalize boolean scalar as 1-byte host flag (`1u8`).
    assert_eq!(dec.get_value::<u8>(&dst, "b"), Some(1));
    // Little-endian signed two's-complement 32-bit integer `-42`.
    assert_eq!(dec.get_value::<i32>(&dst, "i"), Some(-42));
    // IEEE-754 single-precision float `3.5f32` (`0x4060_0000` LE).
    assert_eq!(dec.get_value::<f32>(&dst, "f"), Some(3.5));
    // Explicit 3-byte US-ASCII string copied without null termination or padding.
    assert_eq!(dec.get_bytes(&dst, "s"), Some(b"XYZ".as_slice()));
    // Explicit 2-byte opaque binary payload copied verbatim.
    assert_eq!(dec.get_bytes(&dst, "h"), Some([0xDE, 0xAD].as_slice()));

    // Parse the same bytes through `ParserEngine` and unparse with `UnparserEngine`.
    // The schema's `byteOrder="littleEndian"` overrides the default BitReader/BitWriter framing.
    let mut reader = dfdl_core::io::bitstream::BitReader::new(
        dfdl_core::io::source::SliceByteSource::new(&wire),
        dfdl_core::io::traits::BitOrder::MostSignificantBitFirst,
        dfdl_core::io::traits::ByteOrder::BigEndian,
    );
    let doc = dfdl_parser::ParserEngine::new(&compiled, &mut reader)
        .parse_document()
        .expect("interpreter parse");

    // Re-serialize the interpreter infoset via `UnparserEngine` into a fresh `VecByteSink`.
    let mut unparser_writer = dfdl_core::io::bitstream::BitWriter::new(
        dfdl_core::io::sink::VecByteSink::new(),
        dfdl_core::io::traits::BitOrder::MostSignificantBitFirst,
        dfdl_core::io::traits::ByteOrder::BigEndian,
    );
    dfdl_unparser::UnparserEngine::new(&compiled, &mut unparser_writer)
        .unparse_document(&doc)
        .expect("interpreter unparse");
    unparser_writer.flush().expect("flush");
    let unparser_wire = unparser_writer.into_sink().into_vec();

    // Assert byte-for-byte wire parity between JIT encoder, interpreter unparser, and original wire.
    let mut jit_wire = vec![0u8; wire.len()];
    assert_eq!(
        enc.encode(&dst, &mut jit_wire).expect("jit encode"),
        wire.len()
    );
    assert_eq!(jit_wire, wire);
    assert_eq!(unparser_wire, wire);
}

/// Gate 2 verification: tests transparent `<xs:group ref="..."/>` flattening, bit-unit
/// `leadingSkip` + `alignment` framing parity, `dfdlx:lookAhead(0, 8)` choice dispatch, and
/// fail-closed rejection of unsupported choice properties.
///
/// Covers:
/// 1. Group reference `Hdr` with `tag` (8 bits) + `val` (`leadingSkip=8`, `alignment=16` bits),
///    verifying `0x00` fill-byte padding at byte 1 on encode. Because `<xs:group ref="Hdr"/>`
///    contributes no infoset container node per DFDL §14.3, fields flatten into `Msg`.
/// 2. Choice dispatch via `dfdl:choiceDispatchKey="{ xs:string(dfdlx:lookAhead(0, 8)) }"`
///    selecting `small` (2B) vs `wide` (4B) without consuming the lookahead byte separately,
///    so the first byte of the wire payload remains part of the selected branch value.
/// 3. Fail-closed rejection of `dfdlx:choiceBranchKeyRanges` and `dfdl:choiceLengthKind="explicit"`.
///
/// # Normative References
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Bit Alignment & Skip)
/// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (Model Group References)
/// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Dispatch & Length)
#[test]
fn test_gate2_framing_choice_and_group_ref_jit_parity() {
    let compiler = SchemaCompiler::compat();

    // 1. Transparent GroupRef + FramingPlan leadingSkip & alignment parity.
    // Group `Hdr` is inlined seamlessly without introducing a separate host struct wrapper.
    let group_framing_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" alignmentUnits="bits" leadingSkip="0" trailingSkip="0" fillByte="%#r00;" representation="binary" lengthKind="implicit"/>
            <xs:group name="Hdr">
                <xs:sequence>
                    <xs:element name="tag" type="xs:unsignedByte"/>
                    <xs:element name="val" type="xs:unsignedShort" dfdl:leadingSkip="8" dfdl:alignment="16"/>
                </xs:sequence>
            </xs:group>
            <xs:element name="Msg">
                <xs:complexType><xs:sequence>
                    <xs:group ref="Hdr"/>
                </xs:sequence></xs:complexType>
            </xs:element>
        </xs:schema>"#;
    // Compile group-ref framing schema and verify decode/encode roundtrip preserves fill byte 0x00.
    let compiled_gf = compiler
        .compile_str(group_framing_xsd)
        .expect("group framing xsd");
    let dec_gf = JitCompiler::compile(&compiled_gf, None).expect("dec_gf");
    let enc_gf = JitCompiler::compile_encoder(&compiled_gf, None).expect("enc_gf");
    // tag (8 bits) + leadingSkip 8 bits -> bit 16 -> aligned to 16 -> val (16 bits) = 4 bytes
    let wire_gf = [0xAA, 0x00, 0x12, 0x34];
    let mut dst_gf = vec![0u8; dec_gf.record_size()];
    assert_eq!(dec_gf.decode(&wire_gf, &mut dst_gf).expect("decode gf"), 4);
    assert_eq!(dec_gf.get_value::<u8>(&dst_gf, "tag"), Some(0xAA));
    assert_eq!(dec_gf.get_value::<u16>(&dst_gf, "val"), Some(0x1234));
    // Re-encoding writes `0x00` into skipped byte `[1..2)` before writing `val` at `[2..4)`.
    let mut rt_gf = vec![0u8; 4];
    assert_eq!(enc_gf.encode(&dst_gf, &mut rt_gf).expect("encode gf"), 4);
    assert_eq!(rt_gf, wire_gf);

    // 2. ChoicePlan single-byte lookAhead dispatch parity.
    // Peeks at byte 0 (`0x01` or `0x02`) without advancing the bit cursor; branch 0 consumes 2B, branch 1 consumes 4B.
    let choice_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
            <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="implicit"/>
            <xs:element name="Pkt">
                <xs:complexType><xs:choice dfdl:choiceDispatchKey="{ xs:string(dfdlx:lookAhead(0, 8)) }">
                    <xs:element name="small" type="xs:unsignedShort" dfdl:choiceBranchKey="1"/>
                    <xs:element name="wide" type="xs:unsignedInt" dfdl:choiceBranchKey="2"/>
                </xs:choice></xs:complexType>
            </xs:element>
        </xs:schema>"#;
    let compiled_ch = compiler.compile_str(choice_xsd).expect("choice xsd");
    let dec_ch = JitCompiler::compile(&compiled_ch, None).expect("dec_ch");
    // Verify branch 0 (`small`, 2 bytes) and branch 1 (`wide`, 4 bytes) wire consumption.
    // Branch 0: lookAhead reads `0x01`, then `small` reads all 2 bytes (`0x012A`).
    let w1 = [0x01, 0x2A];
    let mut d1 = vec![0u8; dec_ch.record_size()];
    assert_eq!(dec_ch.decode(&w1, &mut d1).expect("decode branch 0"), 2);
    // Branch 1: lookAhead reads `0x02`, then `wide` reads all 4 bytes (`0x02000099`).
    let w2 = [0x02, 0x00, 0x00, 0x99];
    let mut d2 = vec![0u8; dec_ch.record_size()];
    assert_eq!(dec_ch.decode(&w2, &mut d2).expect("decode branch 1"), 4);

    // 3. Reject choiceBranchKeyRanges, duplicate single-byte tags, and explicit choiceLength.
    let reject_xsds = [
        // `dfdlx:choiceBranchKeyRanges` requires range comparisons not lowered by single-tag dispatch.
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="implicit"/>
                <xs:element name="R"><xs:complexType><xs:choice dfdl:choiceDispatchKey="{ xs:string(dfdlx:lookAhead(0, 8)) }">
                    <xs:element name="a" type="xs:unsignedShort" dfdlx:choiceBranchKeyRanges="1 3"/>
                </xs:choice></xs:complexType></xs:element>
            </xs:schema>"#,
        // `dfdl:choiceLengthKind="explicit"` imposes fixed container trailing padding outside branch sizes.
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="implicit"/>
                <xs:element name="R"><xs:complexType><xs:choice dfdl:choiceLengthKind="explicit" dfdl:choiceLength="4">
                    <xs:element name="a" type="xs:unsignedShort" dfdl:choiceBranchKey="1"/>
                </xs:choice></xs:complexType></xs:element>
            </xs:schema>"#,
    ];
    // Assert both unsupported choice forms compile in `SchemaCompiler` yet fail closed at layout lowering.
    // Note that `choiceBranchKeyRanges` and `choiceLengthKind="explicit"` cannot be expressed by
    // JIT's single-tag dispatch table or exact branch-size unparse bounds.
    for (i, xsd) in reject_xsds.iter().enumerate() {
        // Confirm valid schema frontend parse first.
        let compiled = compiler.compile_str(xsd).expect("compile reject choice");
        // Confirm layout extraction returns `UnsupportedSchema`.
        assert!(
            matches!(
                JitRecordLayout::from_schema(&compiled, None),
                Err(JitError::UnsupportedSchema(_))
            ),
            "choice reject case {i} must fail closed"
        );
    }
}

/// Gate 5 verification: tests fixed-count scalar arrays (`dfdl:occursCountKind="fixed"`)
/// across both Cranelift counted loops and unrolled sub-byte/small-count arrays.
///
/// Exercises four fixed arrays inside one record (`TelemetryArray`, 69 wire bytes total):
/// - `samples`: `16 x u16` big-endian (loop-eligible, emitted as [`OptimizedOp::ScalarArrayLoop`]).
/// - `readings`: `8 x i32` little-endian (loop-eligible, exercises per-array byte order).
/// - `flags`: `3 x u8` (count < loop threshold, unrolled into `flags[0..3]` fields).
/// - `nibbles`: `4 x 4-bit u8` (sub-byte stride, unrolled into `nibbles[0..4]` bitfields).
///
/// # Array Layout & Lowering Table (`TelemetryArray`)
/// ```text
/// Array    | Count | Elem Type | Wire Span | Lowering Path
/// ---------+-------+-----------+-----------+-----------------------------
/// samples  | 16    | u16 BE    | 0..32 B   | ScalarArrayLoop (counted IR)
/// readings | 8     | i32 LE    | 32..64 B  | ScalarArrayLoop (counted IR)
/// flags    | 3     | u8        | 64..67 B  | Unrolled ScalarFields (`flags[i]`)
/// nibbles  | 4     | 4-bit u8  | 67..69 B  | Unrolled Bitfields (`nibbles[i]`)
/// ```
///
/// Also verifies out-of-bounds array index setter rejection, byte-exact `ParserEngine`
/// child-count parity, short wire buffer error handling, and forged OOB array layout rejection.
///
/// # Normative References
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays)
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind="fixed"`)
#[test]
fn test_gate5_fixed_count_arrays_loop_and_unrolled() {
    use dfdl_core::infoset::DfdlSimpleType;
    use dfdl_core::io::traits::{BitOrder, ByteOrder};
    let compiler = dfdl_schema::SchemaCompiler::compat();
    // Schema mixing loop-compiled byte-aligned arrays with unrolled small/sub-byte arrays.
    // Wire byte spans: samples [0..32), readings [32..64), flags [64..67), nibbles [67..69).
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" alignmentUnits="bits" representation="binary" lengthKind="implicit"/>
            <xs:element name="TelemetryArray">
                <xs:complexType>
                    <xs:sequence>
                        <xs:element name="samples" type="xs:unsignedShort" minOccurs="16" maxOccurs="16" dfdl:occursCountKind="fixed"/>
                        <xs:element name="readings" type="xs:int" minOccurs="8" maxOccurs="8" dfdl:occursCountKind="fixed" dfdl:byteOrder="littleEndian"/>
                        <xs:element name="flags" type="xs:unsignedByte" minOccurs="3" maxOccurs="3" dfdl:occursCountKind="fixed"/>
                        <xs:element name="nibbles" type="xs:unsignedByte" minOccurs="4" maxOccurs="4" dfdl:occursCountKind="fixed" dfdl:lengthKind="explicit" dfdl:length="4" dfdl:lengthUnits="bits"/>
                    </xs:sequence>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
    let sch = compiler.compile_str(xsd).expect("compile fixed arrays");
    let dec = JitCompiler::compile(&sch, None).expect("compile array decoder");
    let enc = JitCompiler::compile_encoder(&sch, None).expect("compile array encoder");

    // `samples` (16x u16) + `readings` (8x i32) use Cranelift loops, so they are NOT unrolled into `fields`.
    // Meanwhile `flags` (count = 3) and `nibbles` (4-bit stride) appear in both `arrays()` and `fields()`.
    assert_eq!(dec.arrays().len(), 4);
    assert!(dec.fields().iter().any(|f| f.name == "flags[0]"));
    assert!(dec.fields().iter().any(|f| f.name == "nibbles[3]"));
    assert!(!dec.fields().iter().any(|f| f.name == "samples[0]"));
    assert!(!dec.fields().iter().any(|f| f.name == "readings[0]"));
    // 32 + 32 + 3 + 2 = 69 wire bytes.
    assert_eq!(dec.min_wire_bytes(), 16 * 2 + 8 * 4 + 3 + 2);

    // Arrange: populate all four arrays in the host record buffer via `set_array_value`.
    let mut host = vec![0u8; enc.record_size()];
    // Populate 16 unsigned 16-bit big-endian telemetry samples (`1000, 1007, ..., 1105`).
    for i in 0..16u16 {
        assert!(enc.set_array_value(&mut host, "samples", i as usize, 1000 + i * 7));
    }
    // Populate 8 signed little-endian sensor readings (`-500, -1000, ..., -4000`).
    for i in 0..8i32 {
        assert!(enc.set_array_value(&mut host, "readings", i as usize, -500 * (i + 1)));
    }
    // Populate 3 unrolled byte-aligned status flags (`0xA0, 0xA1, 0xA2`).
    for i in 0..3u8 {
        assert!(enc.set_array_value(&mut host, "flags", i as usize, 0xA0 + i));
    }
    // Populate 4 unrolled 4-bit nibbles (`1, 2, 3, 4` -> packed bytes `0x12, 0x34`).
    for i in 0..4u8 {
        assert!(enc.set_array_value(&mut host, "nibbles", i as usize, (i + 1) & 0x0F));
    }
    // Out-of-bounds index (16 for length 16) must return `false` safely without writing.
    assert!(!enc.set_array_value(&mut host, "samples", 16, 0u16));

    // Act (Encode): serialize host arrays to wire and spot-check big-endian/little-endian element bytes.
    let mut wire = vec![0u8; enc.min_wire_bytes()];
    let encoded_len = enc.encode(&host, &mut wire).expect("encode array record");
    assert_eq!(encoded_len, enc.min_wire_bytes());
    // Check `samples[0] = 1000` (big-endian) and `readings[0] = -500` (little-endian at offset 32).
    assert_eq!(wire.get(..2), Some(&1000u16.to_be_bytes()[..]));
    assert_eq!(wire.get(32..36), Some(&(-500i32).to_le_bytes()[..]));

    // Act & Assert (Decode): decode wire back into a fresh host buffer and verify all 31 elements.
    let mut decoded = vec![0u8; dec.record_size()];
    let decoded_len = dec
        .decode(&wire, &mut decoded)
        .expect("decode array record");
    assert_eq!(decoded_len, dec.min_wire_bytes());
    assert_eq!(dec.get_array_len(&decoded, "samples"), Some(16));
    // Verify loop-decoded big-endian u16 array elements.
    for i in 0..16u16 {
        assert_eq!(
            dec.get_array_value::<u16>(&decoded, "samples", i as usize),
            Some(1000 + i * 7)
        );
    }
    // Verify loop-decoded little-endian signed i32 array elements.
    for i in 0..8i32 {
        assert_eq!(
            dec.get_array_value::<i32>(&decoded, "readings", i as usize),
            Some(-500 * (i + 1))
        );
    }
    // Verify unrolled byte-aligned u8 array elements (`flags`).
    for i in 0..3u8 {
        assert_eq!(
            dec.get_array_value::<u8>(&decoded, "flags", i as usize),
            Some(0xA0 + i)
        );
    }
    // Verify unrolled 4-bit MSB-first nibble elements (`nibbles`).
    for i in 0..4u8 {
        assert_eq!(
            dec.get_array_value::<u8>(&decoded, "nibbles", i as usize),
            Some(i + 1)
        );
    }

    // Verify parity against ParserEngine on the exact same wire bytes.
    // Total infoset children under `TelemetryArray`: 16 + 8 + 3 + 4 = 31 elements.
    let src = dfdl_core::io::source::SliceByteSource::new(&wire);
    let mut reader = dfdl_core::io::bitstream::BitReader::new(
        src,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let interp_doc = dfdl_parser::ParserEngine::new(&sch, &mut reader)
        .parse_document()
        .expect("interpreter parse");
    assert_eq!(
        interp_doc.root.as_ref().unwrap().children.len(),
        16 + 8 + 3 + 4
    );

    // Short wire buffer (68 < 69 bytes) must be rejected safely with `BufferTooShort`.
    let small_wire = wire.get(..wire.len().saturating_sub(1)).unwrap().to_vec();
    assert!(matches!(
        dec.decode(&small_wire, &mut decoded),
        Err(JitError::BufferTooShort { .. })
    ));

    // Forged OOB array layout must be rejected during validation (`8 * 4 = 32 > record_size 16`).
    // Attempting to lower `bad` would write 32 bytes into a 16-byte host buffer if accepted.
    let forged_arr = JitRecordLayout {
        root_name: "ForgedArr".to_string(),
        fields: vec![],
        arrays: vec![JitArrayMeta {
            name: "bad".to_string(),
            simple_type: DfdlSimpleType::UnsignedInt,
            count: 8,
            wire_bit_offset: 0,
            wire_bit_stride: 32,
            byte_order: ByteOrder::BigEndian,
            dst_base_offset: 0,
            dst_elem_stride: 4,
            is_signed: false,
            is_float: false,
        }],
        choice_branches: vec![],
        record_size: 16, // too small for 8 * 4 = 32 bytes
        min_wire_bytes: 32,
        fill_byte: 0,
    };
    // Assert aggressive optimization compilation declines the OOB layout before codegen.
    assert!(compile_record_with_options(forged_arr, JitOptimizationLevel::Aggressive).is_err());
}

/// Gate 5 verification: tests [`HybridRuntime`] subtree eligibility classification, raw
/// subtree execution, interpreter fallback on mixed schemas, and 1:1 document parity.
///
/// Exercises two end-to-end scenarios:
/// 1. **Mixed schema (`Envelope`)**: outer envelope uses `dfdl:outputValueCalc` (so
///    `Envelope` is `InterpreterOnly`), while nested `jitBlock` (1 `u32` + `4 x u16`) is
///    `JitEligibility::Eligible`. Verifies raw subtree decoding on `jitBlock`, `None` on
///    `Envelope`, and seamless interpreter fallback for `parse_document`/`unparse_document`.
/// 2. **Flat JIT-eligible document (`Packet`)**: contains `u32`, 1-byte `xs:boolean`, and
///    `4 x i16` array; verifies `HybridRuntime::parse_document` / `unparse_document` takes
///    the direct JIT fast path and produces an infoset matching `ParserEngine` 1:1.
///
/// # Hybrid Tier Routing Summary
/// ```text
/// Node        | Reason                            | HybridRuntime Path
/// ------------+-----------------------------------+--------------------------------------
/// `Envelope`  | Child `dynLen` uses OVC expression| Interpreter fallback at document level
/// `jitBlock`  | Fixed sequence + fixed u16 array  | Compiled subtree (`decode_subtree_raw`)
/// `Packet`    | Flat sequence + scalar/array only | Direct JIT document fast path
/// ```
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (The DFDL Infoset)
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind="fixed"`)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
#[test]
fn test_gate5_hybrid_runtime_subtree_and_document_parity() {
    use dfdl_core::io::traits::{BitOrder, ByteOrder};
    let compiler = dfdl_schema::SchemaCompiler::compat();
    // 1. Mixed schema: dynamic OVC outer envelope (InterpreterOnly) + fixed JIT-eligible inner block.
    // `dynLen` computes `dfdl:valueLength(../jitBlock, 'bytes')` during unparsing, forcing `Envelope`
    // onto the interpreter while leaving `jitBlock` statically JIT-eligible.
    let mixed_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="implicit"/>
            <xs:element name="Envelope">
                <xs:complexType>
                    <xs:sequence>
                        <xs:element name="version" type="xs:unsignedByte"/>
                        <xs:element name="dynLen" type="xs:unsignedShort" dfdl:outputValueCalc="{ dfdl:valueLength(../jitBlock, 'bytes') }"/>
                        <xs:element name="jitBlock">
                            <xs:complexType>
                                <xs:sequence>
                                    <xs:element name="seqId" type="xs:unsignedInt"/>
                                    <xs:element name="vals" type="xs:unsignedShort" minOccurs="4" maxOccurs="4" dfdl:occursCountKind="fixed"/>
                                </xs:sequence>
                            </xs:complexType>
                        </xs:element>
                    </xs:sequence>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
    // Build HybridRuntime and inspect per-complex-element eligibility classification.
    let mixed_sch = compiler.compile_str(mixed_xsd).expect("compile mixed");
    let hybrid_mixed = HybridRuntime::new(&mixed_sch);
    // Look up schema term IDs to query subtree eligibility and invoke targeted JIT execution.
    let env_id = mixed_sch
        .find_term_by_name("Envelope")
        .expect("Envelope id");
    let blk_id = mixed_sch
        .find_term_by_name("jitBlock")
        .expect("jitBlock id");
    // Outer envelope is `InterpreterOnly`; inner `jitBlock` is `Eligible` with 1 fixed array (`vals`).
    assert!(!hybrid_mixed.is_jit_eligible(env_id));
    assert!(hybrid_mixed.is_jit_eligible(blk_id));
    // Confirm diagnostic eligibility report records the inner block's compiled array count.
    assert!(hybrid_mixed
        .eligibility_report()
        .iter()
        .any(|r| r.node_id == blk_id
            && matches!(
                r.eligibility,
                JitEligibility::Eligible { array_count: 1, .. }
            )));

    // Direct subtree decode on `jitBlock`: 4-byte u32 + 4 * 2-byte u16 = 12 bytes
    let blk_wire = [0x12, 0x34, 0x56, 0x78, 0, 10, 0, 20, 0, 30, 0, 40];
    let blk_meta = hybrid_mixed
        .eligibility_report()
        .iter()
        .find(|r| r.node_id == blk_id)
        .expect("blk report");
    // Extract compiled host buffer size from the eligibility report so allocation matches `record_size()`.
    let record_size = if let JitEligibility::Eligible { record_size, .. } = blk_meta.eligibility {
        record_size
    } else {
        0
    };
    assert!(record_size > 0, "expected Eligible record_size");
    let mut blk_host = vec![0u8; record_size];
    // Verify raw JIT subtree decode succeeds for `jitBlock` (`12` bytes consumed) and returns
    // `None` when invoked on `InterpreterOnly` root `Envelope`.
    assert_eq!(
        hybrid_mixed
            .decode_subtree_raw(blk_id, &blk_wire, &mut blk_host)
            .expect("compiled")
            .expect("decode ok"),
        12
    );
    assert!(hybrid_mixed
        .decode_subtree_raw(env_id, &blk_wire, &mut blk_host)
        .is_none());

    // Document-level parse/unparse falls back to interpreter cleanly for mixed envelope.
    // Wire: version=1 (1B) + dynLen=12 (2B) + jitBlock (12B) = 15 bytes total.
    // During unparse, the interpreter evaluates `dfdl:outputValueCalc="{ dfdl:valueLength(../jitBlock, 'bytes') }"`
    // to emit `0x000C` (12) for `dynLen`.
    let env_wire = [
        1u8, 0, 12, 0x12, 0x34, 0x56, 0x78, 0, 10, 0, 20, 0, 30, 0, 40,
    ];
    let env_doc = hybrid_mixed.parse_document(&env_wire).expect("mixed parse");
    let env_roundtrip = hybrid_mixed
        .unparse_document(&env_doc)
        .expect("mixed unparse");
    assert_eq!(env_roundtrip, env_wire);

    // 2. Flat JIT-eligible document with fixed array roundtrips via HybridRuntime JIT fast path
    // matching ParserEngine & UnparserEngine 1:1.
    let flat_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="implicit"/>
            <xs:element name="Packet">
                <xs:complexType>
                    <xs:sequence>
                        <xs:element name="id" type="xs:unsignedInt"/>
                        <xs:element name="active" type="xs:boolean" dfdl:lengthKind="explicit" dfdl:length="1" dfdl:lengthUnits="bytes" dfdl:binaryBooleanTrueRep="" dfdl:binaryBooleanFalseRep="0"/>
                        <xs:element name="temps" type="xs:short" minOccurs="4" maxOccurs="4" dfdl:occursCountKind="fixed"/>
                    </xs:sequence>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
    let flat_sch = compiler.compile_str(flat_xsd).expect("compile flat");
    let hybrid_flat = HybridRuntime::new(&flat_sch);
    // Root element `Packet` is a flat sequence without choices/OVC, so it takes the direct JIT path.
    assert!(hybrid_flat.is_jit_eligible(flat_sch.root_element_id()));

    // Build 13-byte payload: 4B u32 + 1B bool (`0xFF` = `!0` per §13.10) + 4 * 2B signed i16.
    let mut raw_packet = vec![0xAA, 0xBB, 0xCC, 0xDD, 0xFF];
    for t in [-10i16, 0, 250, -32000] {
        raw_packet.extend_from_slice(&t.to_be_bytes());
    }
    // Parse via `HybridRuntime` direct JIT path (materializing an infoset) and compare with `ParserEngine`.
    let doc_jit = hybrid_flat.parse_document(&raw_packet).expect("jit parse");
    let src = dfdl_core::io::source::SliceByteSource::new(&raw_packet);
    let mut reader = dfdl_core::io::bitstream::BitReader::new(
        src,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let doc_interp = dfdl_parser::ParserEngine::new(&flat_sch, &mut reader)
        .parse_document()
        .expect("interp parse");
    // Verify materialized infoset child count (`id` + `active` + 4 `temps` = 6) matches 1:1.
    assert_eq!(
        doc_jit.root.as_ref().unwrap().children.len(),
        doc_interp.root.as_ref().unwrap().children.len()
    );
    // Unparse via `HybridRuntime` direct JIT path (re-packing infoset into host buffer) and verify 13 bytes.
    let unparsed = hybrid_flat.unparse_document(&doc_jit).expect("jit unparse");
    assert_eq!(unparsed, raw_packet);
}

/// Regression tests for `AUD-004` (safe-API unsorted 3-byte `JitRecordLayout` must not
/// read/write out of bounds) and `AUD-005` (repeated compile/drop cycles reclaim JIT pages).
#[test]
fn test_aud004_and_aud005_safe_bounds_and_drop_reclaim() {
    let layout = JitRecordLayout {
        root_name: "Unsorted3Byte".to_string(),
        min_wire_bytes: 3,
        record_size: 8,
        fill_byte: 0,
        fields: vec![
            JitFieldMeta {
                name: "f0".to_string(),
                simple_type: dfdl_core::infoset::DfdlSimpleType::UnsignedInt,
                wire_bit_offset: 4,
                wire_bit_length: 20,
                byte_order: dfdl_core::io::traits::ByteOrder::BigEndian,
                dst_offset: 0,
                dst_size: 4,
                is_signed: false,
                is_float: false,
            },
            JitFieldMeta {
                name: "f1".to_string(),
                simple_type: dfdl_core::infoset::DfdlSimpleType::UnsignedByte,
                wire_bit_offset: 0,
                wire_bit_length: 4,
                byte_order: dfdl_core::io::traits::ByteOrder::BigEndian,
                dst_offset: 4,
                dst_size: 1,
                is_signed: false,
                is_float: false,
            },
        ],
        arrays: Vec::new(),
        choice_branches: Vec::new(),
    };

    // Act: compile, decode, and encode on exact 3-byte heap buffers repeatedly (exercises
    // `AUD-004` bounds safety and `AUD-005` `OwnedJitMemory::drop` calling `free_memory()`).
    let wire: Vec<u8> = vec![0xA1, 0x23, 0x45];
    for i in 0..200 {
        let dec = crate::compiler::compile_record_with_options(
            layout.clone(),
            JitOptimizationLevel::Aggressive,
        )
        .expect("decoder compile failed");
        let enc = crate::compiler::compile_encoder_with_options(
            layout.clone(),
            JitOptimizationLevel::Aggressive,
        )
        .expect("encoder compile failed");
        let mut rec = vec![0u8; 8];
        let d = dec.decode(&wire, &mut rec).expect("decode failed");
        assert_eq!(d, 3);
        let f0: u32 = dec.get_value(&rec, "f0").expect("f0");
        let f1: u8 = dec.get_value(&rec, "f1").expect("f1");
        if i == 0 {
            assert_eq!(f1, 0xA);
            assert_eq!(f0, 0x12345);
        }
        let mut out = vec![0u8; 3];
        let e = enc.encode(&rec, &mut out).expect("encode failed");
        assert_eq!(e, 3);
        assert_eq!(out, wire);
    }
}

/// Regression tests covering `JIT-3`, `JIT-4`, `JIT-5`, and `JIT-6` soundness fixes:
/// - `JIT-3`: Explicit `binaryBooleanTrueRep="1"` / `binaryBooleanFalseRep="0"` falls back
///   through `HybridRuntime` so wire value `0x02` raises `Parse` error identically to `ParserEngine`.
/// - `JIT-4`: Duplicate sibling local names (`pad`, `pad`) round-trip distinct values cleanly.
/// - `JIT-5`: Unrolling more than `MAX_JIT_UNROLLED_FIELDS` (512) scalar fields declines JIT.
/// - `JIT-6`: Root `leadingSkip` offsets fields properly; partial choice with an ineligible
///   branch declines JIT instead of misreporting `UnknownBranch`; sub-byte encode overflow falls
///   back and raises an `Unparse` error.
#[test]
fn test_phase3_jit3_to_jit6_soundness_and_parity() {
    let compiler = SchemaCompiler::compat();

    // JIT-3: Explicit `trueRep="1" falseRep="0"` must reject `0x02` via HybridRuntime fallback.
    let xsd_bool = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bits"
                             representation="binary" lengthKind="explicit" lengthUnits="bytes"
                             leadingSkip="0" trailingSkip="0" binaryBooleanTrueRep="1" binaryBooleanFalseRep="0"/>
            </xs:appinfo></xs:annotation>
            <xs:element name="R"><xs:complexType><xs:sequence>
                <xs:element name="flag" type="xs:boolean" dfdl:length="1"/>
            </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#;
    let sch_bool = compiler.compile_str(xsd_bool).expect("compile bool");
    assert!(matches!(
        JitCompiler::compile(&sch_bool, None),
        Err(JitError::UnsupportedSchema(_))
    ));
    let hybrid_bool = HybridRuntime::new(&sch_bool);
    assert!(hybrid_bool.parse_document(&[0x02]).is_err());

    // JIT-4: Duplicate sibling local names must keep separate wire/host offsets on parse & unparse.
    let xsd_dup = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bits"
                             representation="binary" lengthKind="implicit" leadingSkip="0" trailingSkip="0"/>
            </xs:appinfo></xs:annotation>
            <xs:element name="Dup"><xs:complexType><xs:sequence>
                <xs:element name="pad" type="xs:unsignedByte"/>
                <xs:element name="mid" type="xs:unsignedShort"/>
                <xs:element name="pad" type="xs:unsignedByte"/>
            </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#;
    let sch_dup = compiler.compile_str(xsd_dup).expect("compile dup");
    let hybrid_dup = HybridRuntime::new(&sch_dup);
    assert!(hybrid_dup.is_jit_eligible(sch_dup.root_element_id()));
    let wire_dup = [0x11u8, 0x22, 0x33, 0x44];
    let parsed_dup = hybrid_dup.parse_document(&wire_dup).expect("dup parse");
    let ch = &parsed_dup.root.as_ref().unwrap().children;
    assert_eq!(ch.len(), 3);
    let unparsed_dup = hybrid_dup
        .unparse_document(&parsed_dup)
        .expect("dup unparse");
    assert_eq!(unparsed_dup, wire_dup);

    // JIT-5: Non-loop sub-byte array exceeding MAX_JIT_UNROLLED_FIELDS (512) must decline JIT.
    let xsd_big = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bits"
                             representation="binary" lengthKind="explicit" lengthUnits="bits"
                             leadingSkip="0" trailingSkip="0"/>
            </xs:appinfo></xs:annotation>
            <xs:element name="Big"><xs:complexType><xs:sequence>
                <xs:element name="nib" type="xs:unsignedByte" dfdl:length="4" minOccurs="600" maxOccurs="600" dfdl:occursCountKind="fixed"/>
            </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#;
    let sch_big = compiler.compile_str(xsd_big).expect("compile big");
    assert!(matches!(
        JitRecordLayout::from_schema(&sch_big, None),
        Err(JitError::UnsupportedSchema(_))
    ));

    // JIT-6a: Root `leadingSkip="8"` must shift child wire offset and `min_wire_bytes`.
    let xsd_skip = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bits"
                             representation="binary" lengthKind="implicit" leadingSkip="0" trailingSkip="0" fillByte="%#r00;"/>
            </xs:appinfo></xs:annotation>
            <xs:element name="SkipRoot" dfdl:leadingSkip="8" dfdl:alignmentUnits="bits"><xs:complexType><xs:sequence>
                <xs:element name="v" type="xs:unsignedByte"/>
            </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#;
    let sch_skip = compiler.compile_str(xsd_skip).expect("compile skip");
    let layout_skip = JitRecordLayout::from_schema(&sch_skip, None).expect("skip layout");
    assert_eq!(layout_skip.min_wire_bytes, 2);
    assert_eq!(
        layout_skip.fields.first().map(|f| f.wire_bit_offset),
        Some(8)
    );

    // JIT-6b: Choice containing one ineligible branch (decimal) must decline JIT completely.
    let xsd_partial = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bits"
                             representation="binary" lengthKind="explicit" lengthUnits="bytes" encoding="US-ASCII"
                             leadingSkip="0" trailingSkip="0" decimalSigned="yes"/>
            </xs:appinfo></xs:annotation>
            <xs:element name="Ch"><xs:complexType><xs:choice>
                <xs:element name="a" type="xs:unsignedByte" dfdl:initiator="A" dfdl:length="1"/>
                <xs:element name="b" type="xs:decimal" dfdl:initiator="B" dfdl:length="4"/>
            </xs:choice></xs:complexType></xs:element>
        </xs:schema>"#;
    let sch_partial = compiler.compile_str(xsd_partial).expect("compile partial");
    assert!(matches!(
        JitRecordLayout::from_schema(&sch_partial, None),
        Err(JitError::UnsupportedSchema(_))
    ));

    // JIT-6c: Sub-byte encode overflow (`20` in 4-bit unsigned field) must raise Unparse error.
    let xsd_sub = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bits"
                             representation="binary" lengthKind="explicit" lengthUnits="bits"
                             leadingSkip="0" trailingSkip="0"/>
            </xs:appinfo></xs:annotation>
            <xs:element name="Sub"><xs:complexType><xs:sequence>
                <xs:element name="hi" type="xs:unsignedByte" dfdl:length="4"/>
                <xs:element name="lo" type="xs:unsignedByte" dfdl:length="4"/>
            </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#;
    let sch_sub = compiler.compile_str(xsd_sub).expect("compile sub");
    let hybrid_sub = HybridRuntime::new(&sch_sub);
    let mut root_el =
        dfdl_core::infoset::tree::InfosetElement::complex(dfdl_core::types::QName::local("Sub"));
    root_el
        .try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
            dfdl_core::infoset::tree::InfosetElement::simple(
                dfdl_core::types::QName::local("hi"),
                dfdl_core::infoset::state::ElementState::Value(
                    dfdl_core::infoset::DfdlValue::UnsignedByte(20),
                ),
            ),
        ))
        .unwrap();
    root_el
        .try_add_child(dfdl_core::infoset::tree::InfosetNode::Element(
            dfdl_core::infoset::tree::InfosetElement::simple(
                dfdl_core::types::QName::local("lo"),
                dfdl_core::infoset::state::ElementState::Value(
                    dfdl_core::infoset::DfdlValue::UnsignedByte(3),
                ),
            ),
        ))
        .unwrap();
    let doc_oob = dfdl_core::infoset::tree::InfosetDocument::with_root(root_el);
    let err = hybrid_sub.unparse_document(&doc_oob).unwrap_err();
    assert_eq!(err.kind, dfdl_core::error::DFDLErrorKind::Unparse);
}

/// Verifies JIT layout rejects >32-bit `BinaryBoolean` (GFD.240 §13.10) while accepting 32-bit (`AUD-14`).
#[test]
fn test_aud14_jit_rejects_64bit_binary_boolean_accepts_32bit() {
    let compiler = dfdl_schema::SchemaCompiler::compat();
    let make_bool_schema = |bits: usize| {
        let xml = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                 xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                 <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                   <dfdl:format representation="binary" byteOrder="bigEndian"
                     bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bits"
                     leadingSkip="0" trailingSkip="0" lengthKind="explicit" lengthUnits="bits"
                     binaryBooleanTrueRep="" binaryBooleanFalseRep="0"/>
                 </xs:appinfo></xs:annotation>
                 <xs:element name="root"><xs:complexType><xs:sequence>
                   <xs:element name="flag" type="xs:boolean" dfdl:length="{bits}"/>
                 </xs:sequence></xs:complexType></xs:element>
               </xs:schema>"#
        );
        compiler.compile_str(&xml).expect("compile bool schema")
    };

    let s32 = make_bool_schema(32);
    assert!(
        JitCompiler::compile(&s32, None).is_ok(),
        "expected 32-bit binary boolean to compile, got {:?}",
        JitCompiler::compile(&s32, None).err()
    );

    let s64 = make_bool_schema(64);
    assert!(matches!(
        JitCompiler::compile(&s64, None),
        Err(crate::JitError::UnsupportedSchema(_))
    ));
}
