use super::*;

/// Verifies that unsupported DFDL assertions, discriminators, delimiters, and encodings
/// fail closed during JIT compilation with [`JitError::UnsupportedSchema`].
///
/// Guards against silent semantic drops by ensuring the following six constructs are
/// rejected during layout lowering rather than miscompiled:
/// 1. `dfdl:assert` XPath assertions (`{ . gt 0 }`).
/// 2. `dfdl:discriminator` speculative branch predicates.
/// 3. Sequence `dfdl:separator` delimiters.
/// 4. Non-choice-branch `dfdl:initiator` framing strings.
/// 5. Variable-length `dfdl:lengthKind="delimited"` elements.
/// 6. Multi-byte `UTF-16BE` text encoding (`xs:string`).
///
/// # Normative References
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:assert`)
/// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (`dfdl:discriminator`)
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters and `lengthKind`)
#[test]
fn test_jit_rejects_unsupported_dfdl_properties_fail_closed() {
    let compiler = SchemaCompiler::compat();
    // Each schema is valid DFDL for the interpreter but outside the static JIT contract.
    let rejected_schemas = [
        // Assert statement on sequence member (requires runtime XPath evaluation).
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="R"><xs:complexType><xs:sequence>
        <xs:element name="x" type="xs:unsignedInt" dfdl:length="4">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:assert>{ . gt 0 }</dfdl:assert></xs:appinfo></xs:annotation>
        </xs:element>
    </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#,
        // Discriminator on element (requires speculative point-of-uncertainty tracking).
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="R"><xs:complexType><xs:sequence>
        <xs:element name="x" type="xs:unsignedInt" dfdl:length="4">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:discriminator testKind="expression">{ . gt 0 }</dfdl:discriminator></xs:appinfo></xs:annotation>
        </xs:element>
    </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#,
        // Sequence separator (requires delimiter scanning and separator policy handling).
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="R"><xs:complexType><xs:sequence dfdl:separator=",">
        <xs:element name="x" type="xs:unsignedInt" dfdl:length="4"/>
    </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#,
        // Non-choice-branch initiator framing (only 1-byte choice branch initiators are supported).
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="R"><xs:complexType><xs:sequence>
        <xs:element name="x" type="xs:unsignedInt" dfdl:length="4" dfdl:initiator="H"/>
    </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#,
        // Delimited lengthKind (non-constant wire size requires runtime delimiter search).
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="R"><xs:complexType><xs:sequence>
        <xs:element name="s" type="xs:string" dfdl:lengthKind="delimited"/>
    </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#,
        // Multi-byte UTF-16 string encoding (JIT text codec supports single-byte US-ASCII / UTF-8 byte spans only).
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" lengthUnits="bytes" encoding="UTF-16BE" lengthKind="explicit"/>
    <xs:element name="R"><xs:complexType><xs:sequence>
        <xs:element name="s" type="xs:string" dfdl:length="4"/>
    </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#,
    ];

    // Assert every schema compiles semantically but fails closed with `UnsupportedSchema` in JIT.
    for (idx, xsd) in rejected_schemas.iter().enumerate() {
        let schema = compiler.compile_str(xsd).expect("schema should compile");
        let dec_res = JitCompiler::compile(&schema, None);
        assert!(
            matches!(dec_res, Err(JitError::UnsupportedSchema(_))),
            "schema #{idx} unexpectedly accepted by JIT: {:?}",
            dec_res.err()
        );
    }
}

/// Verifies that choice host-record accessors (`get_value`, `get_bytes`, `set_value`,
/// `set_bytes`) respect the active `u32` branch discriminant stored at bytes `[0..4)`.
///
/// Tests two choice branches (`b0` with `u16` `payload` + `a_only`, and `b1` with `u32`
/// `payload` + `b_only`, plus a shared-name `raw_data` string), confirming:
/// - Inactive branch fields return `None` on decode.
/// - Colliding field names (`payload`, `raw_data`) resolve to the active branch's slot and
///   type width once the discriminant is set.
/// - Setting the discriminant via [`JitEncoder::set_discriminant`] routes subsequent
///   [`JitEncoder::set_value`] / [`JitEncoder::set_bytes`] calls to branch 1 before encoding.
///
/// # Branch Memory Layout Comparison
/// ```text
/// b0 (tag=1): tag0 (u8) | a_only (u8) | payload (u16) | raw_data ([u8; 2]) -> 6 wire bytes
/// b1 (tag=2): tag1 (u8) | payload (u32) | b_only (u8) | raw_data ([u8; 2]) -> 8 wire bytes
/// ```
///
/// # Normative References
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
#[test]
fn test_jit_choice_active_discriminant_guards_field_access() {
    // Two-branch choice with overlapping field names (`payload`, `raw_data`) and distinct types.
    // In `b0`, `payload` is `u16` and `raw_data` starts after 4 bytes; in `b1`, `payload` is `u32`.
    let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="ISO-8859-1" lengthKind="explicit"/>
    <xs:element name="ChoiceFrame">
        <xs:complexType>
            <xs:sequence>
                <xs:choice dfdl:choiceDispatchKey="{ xs:string(dfdlx:lookAhead(0, 8)) }">
                    <xs:element name="b0" dfdl:choiceBranchKey="1">
                        <xs:complexType>
                            <xs:sequence>
                                <xs:element name="tag0" type="xs:unsignedByte" dfdl:length="1"/>
                                <xs:element name="a_only" type="xs:unsignedByte" dfdl:length="1"/>
                                <xs:element name="payload" type="xs:unsignedShort" dfdl:length="2"/>
                                <xs:element name="raw_data" type="xs:string" dfdl:representation="text" dfdl:length="2"/>
                            </xs:sequence>
                        </xs:complexType>
                    </xs:element>
                    <xs:element name="b1" dfdl:choiceBranchKey="2">
                        <xs:complexType>
                            <xs:sequence>
                                <xs:element name="tag1" type="xs:unsignedByte" dfdl:length="1"/>
                                <xs:element name="payload" type="xs:unsignedInt" dfdl:length="4"/>
                                <xs:element name="b_only" type="xs:unsignedByte" dfdl:length="1"/>
                                <xs:element name="raw_data" type="xs:string" dfdl:representation="text" dfdl:length="2"/>
                            </xs:sequence>
                        </xs:complexType>
                    </xs:element>
                </xs:choice>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

    // Arrange: compile decoder and encoder for `ChoiceFrame`.
    let compiler = SchemaCompiler::compat();
    let schema = compiler.compile_str(xsd).expect("schema compile");
    let dec = JitCompiler::compile(&schema, None).expect("dec");
    let enc = JitCompiler::compile_encoder(&schema, None).expect("enc");

    // Decode branch 0 (tag = 1): a_only=0x2A, payload=0x1234 (u16), raw_data=[0xAA, 0xBB]
    // Branch 1 fields (`b_only`) must return `None` when branch 0 is active.
    let mut dst = vec![0u8; dec.record_size()];
    let wire0 = [1u8, 0x2A, 0x12, 0x34, b'A', b'B'];
    assert_eq!(dec.decode(&wire0, &mut dst).expect("decode b0"), 6);
    assert_eq!(dec.get_value::<u8>(&dst, "a_only"), Some(0x2A));
    assert_eq!(dec.get_value::<u8>(&dst, "b_only"), None);
    assert_eq!(dec.get_value::<u16>(&dst, "payload"), Some(0x1234));
    assert_eq!(dec.get_bytes(&dst, "raw_data"), Some(&b"AB"[..]));
    assert_eq!(dec.get_bytes(&dst, "b_only"), None);

    // Decode branch 1 (tag = 2): payload=0xCAFEBABE (u32), b_only=0x7F, raw_data="CD"
    // Branch 0 fields (`a_only`) must now return `None`, and `payload` resolves to `u32`.
    // Zero-fill `dst` first to prove branch 1 writes every active slot independently of prior state.
    dst.fill(0);
    let wire1 = [2u8, 0xCA, 0xFE, 0xBA, 0xBE, 0x7F, b'C', b'D'];
    assert_eq!(dec.decode(&wire1, &mut dst).expect("decode b1"), 8);
    assert_eq!(dec.get_value::<u8>(&dst, "a_only"), None);
    assert_eq!(dec.get_value::<u8>(&dst, "b_only"), Some(0x7F));
    assert_eq!(dec.get_value::<u32>(&dst, "payload"), Some(0xCAFE_BABE));
    assert_eq!(dec.get_bytes(&dst, "raw_data"), Some(&b"CD"[..]));
    assert_eq!(dec.get_bytes(&dst, "a_only"), None);

    // Encoder: setting discriminant first selects branch 1's `payload` (u32) cleanly
    // Look up branch 1's internal discriminant index from `choice_branches()` metadata.
    let mut enc_buf = vec![0u8; enc.record_size()];
    let branch1_disc = dec
        .choice_branches()
        .iter()
        .find(|b| b.tag_value == 2)
        .expect("branch 1")
        .discriminant;
    // Write `[0..4)` discriminant before populating branch 1 fields (`tag1`, `payload`, `b_only`, `raw_data`).
    assert!(enc.set_discriminant(&mut enc_buf, branch1_disc));
    assert!(enc.set_value::<u8>(&mut enc_buf, "tag1", 2));
    assert!(enc.set_value::<u32>(&mut enc_buf, "payload", 0xDEADBEEF));
    assert!(enc.set_value::<u8>(&mut enc_buf, "b_only", 0x55));
    assert!(enc.set_bytes(&mut enc_buf, "raw_data", b"XY"));
    // Verify 8-byte wire output reflects branch 1 layout.
    let mut out = vec![0u8; 8];
    assert_eq!(enc.encode(&enc_buf, &mut out).expect("encode b1"), 8);
    assert_eq!(out, [2u8, 0xDE, 0xAD, 0xBE, 0xEF, 0x55, b'X', b'Y']);
}

/// Verifies tight 1-byte destination packing for odd-length `xs:string` (5B) and
/// `xs:hexBinary` (7B) fields without power-of-two over-alignment padding.
///
/// Confirms that [`JitRecordLayout`] assigns contiguous destination byte offsets:
/// ```text
/// Host Bytes | Slot       | Alignment
/// -----------+------------+----------
/// 0..4       | (reserved) | 4-byte discriminant header
/// 4..5       | tag        | 1-byte aligned u8
/// 5..10      | s5         | 1-byte aligned 5-byte string
/// 10..17     | h7         | 1-byte aligned 7-byte hexBinary
/// 17..24     | (tail pad) | rounded up to 8-byte multiple (`record_size = 24`)
/// ```
///
/// # Normative References
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Simple Types: `xs:string`, `xs:hexBinary`)
#[test]
fn test_non_power_of_two_field_alignment() {
    // Schema combining a 1-byte scalar, a 5-byte US-ASCII string, and a 7-byte hexBinary blob.
    let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <xs:annotation>
        <xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         lengthKind="explicit" lengthUnits="bytes" encoding="ISO-8859-1"
                         alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                         textTrimKind="none" textPadKind="none"/>
        </xs:appinfo>
    </xs:annotation>
    <xs:element name="pkt">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="tag" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:element name="s5" type="xs:string" dfdl:representation="text" dfdl:length="5"/>
                <xs:element name="h7" type="xs:hexBinary" dfdl:length="7"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

    // Arrange: inspect computed layout offsets directly before compiling codecs.
    let compiler = SchemaCompiler::compat();
    let schema = compiler.compile_str(xsd).expect("schema compile");
    let layout = crate::layout::JitRecordLayout::from_schema(&schema, None).expect("layout");
    let offsets: Vec<(&str, usize)> = layout
        .fields
        .iter()
        .map(|f| (f.name.as_str(), f.dst_offset))
        .collect();
    // Assert: byte-slice fields pack tightly at offsets 4, 5, and 10 without 8-byte padding gaps.
    assert_eq!(offsets, vec![("tag", 4), ("s5", 5), ("h7", 10)]);

    let dec = JitCompiler::compile(&schema, None).expect("dec");
    let enc = JitCompiler::compile_encoder(&schema, None).expect("enc");

    // Tight byte packing without non-power-of-two masking waste:
    // 4B discriminant + 1B tag + 5B s5 + 7B h7 = 17B -> rounded up to 8B boundary = 24B
    assert_eq!(dec.record_size(), 24);
    assert_eq!(enc.record_size(), 24);

    // Act & Assert (Decode): verify 13 wire bytes decode into expected scalar and byte slices.
    // Byte layout: `[0..1)` `tag=0x2A`, `[1..6)` `s5="hello"`, `[6..13)` `h7=[1..=7]`.
    let wire = b"\x2Ahello\x01\x02\x03\x04\x05\x06\x07";
    let mut dst = vec![0u8; dec.record_size()];
    assert_eq!(dec.decode(wire, &mut dst).expect("decode"), 13);
    // `get_value` reads `tag` from slot offset 4; `get_bytes` returns slices at offsets 5 and 10.
    assert_eq!(dec.get_value::<u8>(&dst, "tag"), Some(0x2A));
    assert_eq!(dec.get_bytes(&dst, "s5"), Some(&b"hello"[..]));
    assert_eq!(
        dec.get_bytes(&dst, "h7"),
        Some(&[1u8, 2, 3, 4, 5, 6, 7][..])
    );

    // Act & Assert (Encode): populate fresh host buffer via setters and verify exact 13-byte output.
    // `set_bytes` copies directly into unaligned host byte slices `[5..10)` and `[10..17)` without
    // disturbing adjacent fields or `[17..24)` tail padding.
    let mut enc_buf = vec![0u8; enc.record_size()];
    assert!(enc.set_value::<u8>(&mut enc_buf, "tag", 0x2A));
    assert!(enc.set_bytes(&mut enc_buf, "s5", b"hello"));
    assert!(enc.set_bytes(&mut enc_buf, "h7", &[1, 2, 3, 4, 5, 6, 7]));
    // Allocate the exact 13-byte wire output slice and confirm roundtrip equality.
    let mut out = vec![0u8; 13];
    assert_eq!(enc.encode(&enc_buf, &mut out).expect("encode"), 13);
    assert_eq!(&out[..], &wire[..]);
}

/// Regression suite covering P0 JIT safety and correctness fixes:
/// - **P0-11**: Implicit 32-bit `xs:boolean` (`dst_size = 1` normalized `0`/`1` store/load)
///   and exact 3-byte records containing a 17-bit bitfield crossing bytes `0..3` without
///   reading or writing past byte 2.
/// - **P0-13**: Arithmetic sign extension for signed sub-byte integers (5-bit `xs:byte` `-1`).
/// - **P0-12**: Fail-closed rejection of choices lacking branch keys/initiators, choices
///   with sequence siblings, and unsupported `choiceDispatchKey` expressions (such as
///   `./tag` or `dfdlx:lookAhead(0, 16)`).
/// - **P0-14**: Fail-closed rejection of dynamic `dfdl:length="{ ../len }"`.
///
/// # Normative References
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary Booleans)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Signed Binary Integers)
/// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Dispatch Key)
#[test]
fn test_p0_jit_boolean_subbyte_oob_signed_and_fail_closed_guards() {
    let compiler = SchemaCompiler::compat();

    // P0-11 (Boolean 32-bit implicit length + safe dst_size=1 store/load) + P0-13 (signed 5-bit negative integer)
    // + P0-11 (exact 3-byte record with 17-bit bitfield crossing byte 0..3 -> no OOB read/write past byte 2).
    // `xs:boolean` with implicit length occupies 4 bytes on the wire (`min_wire_bytes = 4 + 1 = 5`).
    let xsd_bool = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                 alignment="1" alignmentUnits="bits" representation="binary"
                 lengthUnits="bits" encoding="US-ASCII" lengthKind="explicit"
                 leadingSkip="0" trailingSkip="0" binaryBooleanTrueRep="1" binaryBooleanFalseRep="0"/>
    <xs:element name="Rec">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="flag" type="xs:boolean" dfdl:lengthKind="implicit"/>
                <xs:element name="guard" type="xs:unsignedByte" dfdl:length="8"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
    // Explicit `binaryBooleanTrueRep="1"` with `binaryBooleanFalseRep="0"` must decline JIT
    // so non-`{0, 1}` wire values raise Parse Error in the interpreter instead of decoding true (`JIT-3`).
    let schema_bool_explicit = compiler
        .compile_str(xsd_bool)
        .expect("bool explicit schema");
    assert!(matches!(
        JitCompiler::compile(&schema_bool_explicit, None),
        Err(JitError::UnsupportedSchema(_))
    ));
    // Standard boolean (`binaryBooleanTrueRep=""`, `binaryBooleanFalseRep="0"`) decodes non-zero as true.
    let xsd_bool_std =
        xsd_bool.replace(r#"binaryBooleanTrueRep="1""#, r#"binaryBooleanTrueRep="""#);
    let schema_bool = compiler.compile_str(&xsd_bool_std).expect("bool schema");
    let dec_bool = JitCompiler::compile(&schema_bool, None).expect("dec bool");
    let enc_bool = JitCompiler::compile_encoder(&schema_bool, None).expect("enc bool");
    assert_eq!(dec_bool.min_wire_bytes(), 5);
    // Pre-fill `dst` with `0xAA` to verify boolean write uses a 1-byte store without clobbering neighbors.
    let mut dst = vec![0xAAu8; dec_bool.record_size()];
    // Non-zero 32-bit wire word `0x12345678` normalizes to `1` in `flag`; `guard` holds `0x55`.
    let wire_true = [0x12, 0x34, 0x56, 0x78, 0x55];
    assert_eq!(dec_bool.decode(&wire_true, &mut dst).expect("decode"), 5);
    assert_eq!(dec_bool.get_value::<u8>(&dst, "flag"), Some(1));
    assert_eq!(dec_bool.get_value::<u8>(&dst, "guard"), Some(0x55));

    // Per GFD.240 §13.10, `binaryBooleanTrueRep="" binaryBooleanFalseRep="0"` unparses `true`
    // as bitwise complement `!0 & mask` (`0xFFFFFFFF`), matching `UnparserEngine`.
    let mut out_wire = vec![0u8; 5];
    assert_eq!(enc_bool.encode(&dst, &mut out_wire).expect("encode"), 5);
    assert_eq!(out_wire, [0xFF, 0xFF, 0xFF, 0xFF, 0x55]);

    // Signed 5-bit (-1) + 17-bit sub-byte bitfield + 2-bit tail = 24 bits = exact 3 bytes
    // Note: a 3-byte input slice prevents 32-bit over-reads; the JIT must use <= 3-byte/byte-safe loads.
    let xsd_bits = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                 alignment="1" alignmentUnits="bits" representation="binary"
                 lengthUnits="bits" encoding="US-ASCII" lengthKind="explicit"
                 leadingSkip="0" trailingSkip="0"/>
    <xs:element name="BitsRec">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="s5" type="xs:byte" dfdl:length="5"/>
                <xs:element name="mid17" type="xs:unsignedInt" dfdl:length="17"/>
                <xs:element name="tail2" type="xs:unsignedByte" dfdl:length="2"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
    // Verify both Standard and Aggressive modes handle 3-byte exact boundary reads/writes safely.
    let schema_bits = compiler.compile_str(xsd_bits).expect("bits schema");
    for opt in [
        JitOptimizationLevel::Standard,
        JitOptimizationLevel::Aggressive,
    ] {
        let dec_bits =
            JitCompiler::compile_with_options(&schema_bits, None, opt).expect("dec bits");
        let enc_bits =
            JitCompiler::compile_encoder_with_options(&schema_bits, None, opt).expect("enc bits");
        assert_eq!(dec_bits.min_wire_bytes(), 3);
        // Wire bits: 11111 (s5=-1) | 1_0101_0101_0101_0101 (0x15555) | 10 (2)
        // Byte 0: 11111_101 = 0xFD, Byte 1: 01010101 = 0x55, Byte 2: 010101_10 = 0x56
        let wire_bits = [0xFDu8, 0x55, 0x56];
        let mut dst_bits = vec![0u8; dec_bits.record_size()];
        assert_eq!(
            dec_bits
                .decode(&wire_bits, &mut dst_bits)
                .expect("decode bits"),
            3
        );
        // 5-bit `11111` sign-extends to `0xFF` (`-1i8`), not `31u8`.
        assert_eq!(dec_bits.get_value::<i8>(&dst_bits, "s5"), Some(-1));
        // 17-bit `mid17` spans bytes 0..=2 without reading byte 3 out of bounds.
        assert_eq!(dec_bits.get_value::<u32>(&dst_bits, "mid17"), Some(0x15555));
        // Final 2 bits `10` decode to `2u8`.
        assert_eq!(dec_bits.get_value::<u8>(&dst_bits, "tail2"), Some(2));

        // Re-encoding `s5 = -1` (5 bits), `mid17 = 0x15555`, `tail2 = 2` must reproduce `[0xFD, 0x55, 0x56]`.
        let mut out_bits = vec![0u8; 3];
        assert_eq!(
            enc_bits
                .encode(&dst_bits, &mut out_bits)
                .expect("encode bits"),
            3
        );
        assert_eq!(out_bits, wire_bits);
    }

    // P0-12: Choice with missing choiceBranchKey/initiator must be rejected with UnsupportedSchema.
    // Without a static tag or initiator, speculative backtracking across branches is required.
    let xsd_bad_choice = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="US-ASCII" lengthKind="explicit"/>
    <xs:element name="BadChoice">
        <xs:complexType>
            <xs:sequence>
                <xs:choice>
                    <xs:element name="a" type="xs:unsignedByte" dfdl:length="1"/>
                    <xs:element name="b" type="xs:unsignedShort" dfdl:length="2"/>
                </xs:choice>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
    // `BadChoice` lacks any initiator, lookAhead dispatch key, or branch tag discriminator.
    let schema_bad_choice = compiler
        .compile_str(xsd_bad_choice)
        .expect("bad choice compile");
    assert!(matches!(
        JitCompiler::compile(&schema_bad_choice, None),
        Err(JitError::UnsupportedSchema(_))
    ));

    // P0-12: Choice with sibling field must be rejected with UnsupportedSchema.
    // JIT choice layouts assume the choice is the sole root-level (or sole branch) discriminant carrier.
    let xsd_sibling_choice = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="US-ASCII" lengthKind="explicit"/>
    <xs:element name="SiblingChoice">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="hdr" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:choice>
                    <xs:element name="a" type="xs:unsignedByte" dfdl:length="1" dfdl:choiceBranchKey="1"/>
                </xs:choice>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
    // Reject choice with preceding sibling element `hdr` (`UnsupportedSchema`).
    let schema_sibling_choice = compiler
        .compile_str(xsd_sibling_choice)
        .expect("sibling compile");
    assert!(matches!(
        JitCompiler::compile(&schema_sibling_choice, None),
        Err(JitError::UnsupportedSchema(_))
    ));

    // P0-14: Dynamic dfdl:length="{ ../len }" must be rejected with UnsupportedSchema.
    // Runtime length expressions make wire offsets data-dependent and ineligible for static layout lowering.
    let xsd_dyn_len = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="US-ASCII" lengthKind="explicit"/>
    <xs:element name="DynLen">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="len" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:element name="payload" type="xs:hexBinary" dfdl:length="{ ../len }"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
    // Reject runtime XPath length expression `{ ../len }` (`UnsupportedSchema`).
    let schema_dyn_len = compiler.compile_str(xsd_dyn_len).expect("dyn len compile");
    assert!(matches!(
        JitCompiler::compile(&schema_dyn_len, None),
        Err(JitError::UnsupportedSchema(_))
    ));

    // P0-12: Arbitrary non-lookAhead(0, 8) choiceDispatchKey must be rejected with UnsupportedSchema.
    // Dispatching on an already-parsed sibling element `./tag` requires XPath infoset evaluation.
    let xsd_bad_dispatch = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="US-ASCII" lengthKind="explicit"/>
    <xs:element name="BadDispatch">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="tag" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:choice dfdl:choiceDispatchKey="{ xs:string(./tag) }">
                    <xs:element name="a" type="xs:unsignedByte" dfdl:length="1" dfdl:choiceBranchKey="1"/>
                </xs:choice>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
    // Reject non-lookAhead `choiceDispatchKey="{ xs:string(./tag) }"` (`UnsupportedSchema`).
    let schema_bad_dispatch = compiler
        .compile_str(xsd_bad_dispatch)
        .expect("bad dispatch compile");
    assert!(matches!(
        JitCompiler::compile(&schema_bad_dispatch, None),
        Err(JitError::UnsupportedSchema(_))
    ));

    // Only 1-byte `dfdlx:lookAhead(0, 8)` is JIT-supported; 16-bit lookAhead must fail closed.
    // Verifies the error message explicitly cites `choiceDispatchKey` diagnostics.
    let xsd_bad_lookahead = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="US-ASCII" lengthKind="explicit"/>
    <xs:element name="BadLookAheadDispatch">
        <xs:complexType>
            <xs:sequence>
                <xs:choice dfdl:choiceDispatchKey="{ xs:string(dfdlx:lookAhead(0, 16)) }">
                    <xs:element name="a" type="xs:unsignedByte" dfdl:length="1" dfdl:choiceBranchKey="1"/>
                </xs:choice>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
    let schema_bad_lookahead = compiler
        .compile_str(xsd_bad_lookahead)
        .expect("bad lookahead compile");
    assert!(matches!(
        JitCompiler::compile(&schema_bad_lookahead, None),
        Err(JitError::UnsupportedSchema(ref msg)) if msg.contains("choiceDispatchKey")
    ));
}

/// Verifies DFDL §12.1 framing order (`leadingSkip -> alignment`), group alignment,
/// `fillByte` wire gap initialization, and fail-closed rejection of unsafe properties.
///
/// Exercises:
/// - **P1-18**: Automatic alignment after `leadingSkip` and sequence group alignment, plus
///   encoder gap-filling with `dfdl:fillByte="%#rAA;"`, and rejection of unaligned
///   `dfdlx:alignmentKind="manual"` offsets.
/// - **P1-19**: Exhaustive rejection of unsupported float reps (`ibm390Hex`), raw non-UTF-8
///   encodings (`ISO-8859-1`), character-unit UTF-8 strings, text trimming/padding,
///   `encodingErrorPolicy="error"`, string truncation, calendar types, `dfdlx:repType`,
///   unordered sequences, `parseOnly` policy, and `hiddenGroupRef`.
///
/// # Framing Offset Calculation (`FrameTest`)
/// ```text
/// Step                        | Wire Bit | Wire Byte | Notes
/// ----------------------------+----------+-----------+----------------------------
/// `b1` (1B unsignedByte)      | 0..8     | 0..1      | Consumes 1 byte
/// Inner sequence alignment=2  | 8..16    | 1..2      | 1 fill byte (0xAA)
/// `b2` leadingSkip=1          | 16..24   | 2..3      | Skip applied before align!
/// `b2` alignment=4            | 24..32   | 3..4      | Aligns 3 -> 4 (fill 0xAA)
/// `b2` (1B unsignedByte)      | 32..40   | 4..5      | Consumes byte 4 (5B total)
/// ```
///
/// # Normative References
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Framing, Alignment, Skip, Fill Byte)
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Text String Properties)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
#[test]
fn test_p1_jit_framing_fill_byte_group_alignment_and_fail_closed() {
    let compiler = SchemaCompiler::compat();

    // P1-18: leadingSkip BEFORE alignment + group alignment + fillByte pre-initialization.
    // b1 (1 byte, offset 0..1), then group with alignment=2 adds 1 fill byte (0xAA at byte 1)
    // then elem b2 with leadingSkip=1 & alignment=4 adds skip byte at offset 2, pads to byte 4
    // (bytes 2..4 filled with 0xAA), then b2 at byte 4..5. Total 5 bytes.
    let xsd_frame = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
    <dfdl:format byteOrder="bigEndian" alignment="1" dfdlx:alignmentKind="automatic"
                 alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                 representation="binary" lengthUnits="bytes"
                 encoding="US-ASCII" lengthKind="explicit" fillByte="%#rAA;"/>
    <xs:element name="FrameTest">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="b1" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:sequence dfdl:alignment="2">
                    <xs:element name="b2" type="xs:unsignedByte" dfdl:leadingSkip="1" dfdl:alignment="4" dfdl:length="1"/>
                </xs:sequence>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
    // Compile layout and verify `b2` lands at bit offset 32 (byte 4).
    // If alignment were wrongly applied before `leadingSkip`, `b2` would land at byte 5 instead of 4.
    let schema_frame = compiler.compile_str(xsd_frame).expect("frame schema");
    let layout = JitRecordLayout::from_schema(&schema_frame, None).expect("frame layout");
    assert_eq!(layout.fields.get(1).map(|f| f.wire_bit_offset), Some(32));
    // Compile both native codecs and confirm `min_wire_bytes` includes trailing fill/skip framing.
    let dec = JitCompiler::compile(&schema_frame, None).expect("dec frame");
    let enc = JitCompiler::compile_encoder(&schema_frame, None).expect("enc frame");
    assert_eq!(dec.min_wire_bytes(), 5);

    // Decode skips bytes 1..4 on the wire regardless of their contents (`0xFF`).
    // The decoder validates buffer length (`5`) and loads only byte 0 (`b1`) and byte 4 (`b2`).
    let mut dst = vec![0u8; dec.record_size()];
    let wire = [0x11u8, 0xFF, 0xFF, 0xFF, 0x22];
    assert_eq!(dec.decode(&wire, &mut dst).expect("decode"), 5);
    assert_eq!(dec.get_value::<u8>(&dst, "b1"), Some(0x11));
    assert_eq!(dec.get_value::<u8>(&dst, "b2"), Some(0x22));

    // Encode pre-fills all skip/alignment gap bytes `[1..4)` with `fillByte = 0xAA`.
    // Pre-seeding `out` with `0x00` confirms the encoder actively writes `0xAA` over all gap bytes.
    let mut out = vec![0x00u8; 5];
    assert_eq!(enc.encode(&dst, &mut out).expect("encode"), 5);
    assert_eq!(out, [0x11, 0xAA, 0xAA, 0xAA, 0x22]);

    // P1-18: alignmentKind="manual" with unaligned offset must be rejected fail-closed.
    // Under manual alignment, `b` at byte 1 violates `alignment="2"`, which is a schema/alignment error.
    let xsd_manual = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
    <dfdl:format byteOrder="bigEndian" alignment="1" dfdlx:alignmentKind="manual"
                 alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                 representation="binary" lengthUnits="bytes"
                 encoding="US-ASCII" lengthKind="explicit"/>
    <xs:element name="ManualAlign">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="a" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:element name="b" type="xs:unsignedShort" dfdl:alignment="2" dfdl:length="2"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
    // Compile the schema AST/model and verify JIT layout lowering rejects mismatched manual alignment.
    let schema_manual = compiler.compile_str(xsd_manual).expect("manual schema");
    assert!(matches!(
        JitCompiler::compile(&schema_manual, None),
        Err(JitError::UnsupportedSchema(_))
    ));

    // P1-19: All unsafe DFDL properties/types must fail closed with UnsupportedSchema.
    let unsupported_schemas = [
        // ibm390Hex float (JIT float codec supports IEEE-754 only).
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" binaryFloatRep="ibm390Hex" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="f" type="xs:float" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        // UTF-8 with lengthUnits="bytes" (raw copy would bypass UTF-8 validation/U+FFFD replacement; `AUD-H04`).
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" encoding="UTF-8" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="s" type="xs:string" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        // UTF-8 with lengthUnits="characters" (variable-width code points have non-constant byte length).
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" encoding="UTF-8" lengthKind="explicit" lengthUnits="characters"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="s" type="xs:string" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        // textTrimKind != none (JIT does not strip pad characters on decode).
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" encoding="US-ASCII" lengthKind="explicit" lengthUnits="bytes" textTrimKind="padChar" textStringPadCharacter="%SP;"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="s" type="xs:string" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        // textPadKind != none (JIT does not insert pad characters on encode).
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" encoding="US-ASCII" lengthKind="explicit" lengthUnits="bytes" textPadKind="padChar" textStringPadCharacter="%SP;" textStringJustification="left"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="s" type="xs:string" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        // encodingErrorPolicy="error" (JIT copies raw string bytes without validation).
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" encoding="US-ASCII" lengthKind="explicit" lengthUnits="bytes" encodingErrorPolicy="error"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="s" type="xs:string" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        // truncateSpecifiedLengthString="yes" (unparse truncation semantics require interpreter).
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" encoding="US-ASCII" lengthKind="explicit" lengthUnits="bytes" truncateSpecifiedLengthString="yes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="s" type="xs:string" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        // calendar type (BCD/pattern calendar formatting is interpreter-only).
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="d" type="xs:date" dfdl:length="4" dfdl:binaryCalendarRep="bcd" dfdl:calendarPatternKind="explicit" dfdl:calendarPattern="yyyyMMdd"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        // dfdlx:repType (enumeration value mapping via representation type requires interpreter).
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:simpleType name="repByte" dfdl:length="1"><xs:restriction base="xs:unsignedByte"/></xs:simpleType>
                <xs:simpleType name="enumType" dfdlx:repType="repByte"><xs:restriction base="xs:string"><xs:enumeration value="A" dfdlx:repValues="1"/></xs:restriction></xs:simpleType>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="e" type="enumType"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        // sequenceKind="unordered" (member order permutation is interpreter-only).
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence dfdl:sequenceKind="unordered"><xs:element name="a" type="xs:unsignedByte" dfdl:length="1"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        // parseUnparsePolicy="parseOnly" (asymmetric direction policy is outside symmetric JIT contract).
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes" dfdlx:parseUnparsePolicy="parseOnly"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="a" type="xs:unsignedByte" dfdl:length="1"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        // hiddenGroupRef (hidden infoset suppression and `outputValueCalc` require interpreter).
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:group name="hg"><xs:sequence><xs:element name="h" type="xs:unsignedByte" dfdl:length="1" dfdl:outputValueCalc="{ 1 }"/></xs:sequence></xs:group>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:sequence dfdl:hiddenGroupRef="hg"/><xs:element name="a" type="xs:unsignedByte" dfdl:length="1"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
    ];
    // Assert all 12 unsafe schema variants compile in `SchemaCompiler` yet fail closed in JIT.
    // Each schema must be valid DFDL handled by the interpreter rather than panicking `compile_str`,
    // while `JitCompiler::compile` explicitly refuses lowering with `JitError::UnsupportedSchema`.
    for (idx, xsd) in unsupported_schemas.iter().enumerate() {
        // Confirm schema frontend accepts the DFDL properties cleanly.
        let compiled = compiler.compile_str(xsd).expect("compile unsupported");
        // Confirm JIT gate declines lowering without falling back silently or miscompiling.
        assert!(
            matches!(
                JitCompiler::compile(&compiled, None),
                Err(JitError::UnsupportedSchema(_))
            ),
            "expected UnsupportedSchema for case {idx}"
        );
    }
}

/// Verifies that [`JitRecordLayout::validate`] rejects forged, out-of-bounds, or
/// malformed [`JitRecordLayout`] descriptors before Cranelift code generation.
///
/// # Security Rationale
/// Compiled native codecs emit raw Cranelift base+offset loads/stores inside the
/// prologue-checked `[0..min_wire_bytes)` and `[0..record_size)` slices. Because
/// [`compile_record_with_options`] and [`compile_encoder_with_options`] accept public
/// [`JitRecordLayout`] structs, `validate()` must reject forged descriptors fail-closed:
/// 1. `dst_offset` exceeding `record_size` (`OobDst`).
/// 2. `wire_bit_offset` exceeding `min_wire_bytes * 8` (`OobWire`).
/// 3. Non-power-of-two integer slot widths such as `dst_size = 3` (`BadDstSize`).
/// 4. Choice layouts with `record_size = 0` lacking the `[0..4)` discriminant header (`ChoiceZeroRecord`).
/// 5. Choice branches with `min_wire_bytes = 0` (`ZeroByteBranch`).
/// 6. Layouts exceeding [`layout::MAX_JIT_RECORD_BYTES`] (`TooLarge`).
#[test]
fn test_p0_jit_layout_validation_rejects_forged_oob_layouts() {
    use dfdl_core::infoset::DfdlSimpleType;
    use dfdl_core::io::traits::ByteOrder;

    // Baseline valid 1-byte unsigned field used as a template for forged mutations.
    let valid_field = JitFieldMeta {
        name: "a".to_string(),
        simple_type: DfdlSimpleType::UnsignedByte,
        wire_bit_offset: 0,
        wire_bit_length: 8,
        byte_order: ByteOrder::BigEndian,
        dst_offset: 0,
        dst_size: 1,
        is_signed: false,
        is_float: false,
    };

    // Construct six distinct invalid layouts that would cause OOB Cranelift loads/stores if accepted.
    let forged_layouts = [
        // OOB dst_offset: field write at byte 1,000,000 past `record_size = 8`.
        JitRecordLayout {
            root_name: "OobDst".to_string(),
            fields: vec![JitFieldMeta {
                dst_offset: 1_000_000,
                ..valid_field.clone()
            }],
            arrays: vec![],
            choice_branches: vec![],
            record_size: 8,
            min_wire_bytes: 1,
            fill_byte: 0,
        },
        // OOB wire_bit_offset: bit 64 (byte 8) exceeds `min_wire_bytes = 1` (8 bits).
        JitRecordLayout {
            root_name: "OobWire".to_string(),
            fields: vec![JitFieldMeta {
                wire_bit_offset: 64,
                ..valid_field.clone()
            }],
            arrays: vec![],
            choice_branches: vec![],
            record_size: 8,
            min_wire_bytes: 1,
            fill_byte: 0,
        },
        // Non-power-of-two dst_size = 3: Cranelift integer stores require {1, 2, 4, 8}.
        JitRecordLayout {
            root_name: "BadDstSize".to_string(),
            fields: vec![JitFieldMeta {
                simple_type: DfdlSimpleType::Int,
                wire_bit_length: 24,
                dst_size: 3,
                is_signed: true,
                ..valid_field.clone()
            }],
            arrays: vec![],
            choice_branches: vec![],
            record_size: 8,
            min_wire_bytes: 3,
            fill_byte: 0,
        },
        // Choice with record_size = 0: omits mandatory `[0..4)` u32 discriminant slot.
        JitRecordLayout {
            root_name: "ChoiceZeroRecord".to_string(),
            fields: vec![],
            arrays: vec![],
            choice_branches: vec![JitBranchLayout {
                discriminant: 0,
                tag_value: 1,
                tag_bit_offset: 0,
                tag_bit_length: 8,
                fields: vec![],
                arrays: vec![],
                min_wire_bytes: 1,
                writes_tag_byte: true,
            }],
            record_size: 0,
            min_wire_bytes: 1,
            fill_byte: 0,
        },
        // 0-byte choice branch (OOB tag store/read when `min_wire_bytes == 0`).
        JitRecordLayout {
            root_name: "ZeroByteBranch".to_string(),
            fields: vec![],
            arrays: vec![],
            choice_branches: vec![JitBranchLayout {
                discriminant: 0,
                tag_value: 1,
                tag_bit_offset: 0,
                tag_bit_length: 8,
                fields: vec![],
                arrays: vec![],
                min_wire_bytes: 0,
                writes_tag_byte: true,
            }],
            record_size: 8,
            min_wire_bytes: 0,
            fill_byte: 0,
        },
        // Exceeds MAX_JIT_RECORD_BYTES (16 MiB cap guarding i32 Cranelift offsets).
        JitRecordLayout {
            root_name: "TooLarge".to_string(),
            fields: vec![],
            arrays: vec![],
            choice_branches: vec![],
            record_size: layout::MAX_JIT_RECORD_BYTES + 8,
            min_wire_bytes: 1,
            fill_byte: 0,
        },
    ];

    // Assert both decoder and encoder compilation pipelines fail closed on every forged layout.
    for forged in forged_layouts {
        let name = forged.root_name.clone();
        // Decoder compilation validates layout bounds prior to IR lowering.
        assert!(
            compile_record_with_options(forged.clone(), JitOptimizationLevel::Standard).is_err(),
            "decoder must reject forged layout {name}"
        );
        // Encoder compilation enforces the identical validation gate.
        assert!(
            compile_encoder_with_options(forged, JitOptimizationLevel::Standard).is_err(),
            "encoder must reject forged layout {name}"
        );
    }
}

/// Verifies fail-closed rejection of arbitrary-precision numeric types, non-byte-aligned
/// `xs:hexBinary`/`xs:string` fields, and zero-byte choice branches.
///
/// Confirms [`JitCompiler::compile`] returns [`JitError::UnsupportedSchema`] for:
/// - Arbitrary-precision `xs:decimal`, `xs:integer`, and `xs:nonNegativeInteger` (require
///   `BigDecimal`/`BigInt` representation beyond fixed 64-bit registers).
/// - 20-bit unaligned `xs:hexBinary` and `xs:string` fields (raw byte copies require
///   `wire_bit_offset % 8 == 0` and `wire_bit_length % 8 == 0`).
/// - Empty 0-byte choice branches (`<xs:sequence dfdl:choiceBranchKey="1"/>`).
///
/// # Normative References
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`decimal`, `integer`, `nonNegativeInteger`)
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Simple Types)
#[test]
fn test_p0_jit_rejects_arbitrary_precision_and_unaligned_raw_types() {
    let compiler = SchemaCompiler::compat();
    // Six schema patterns that cannot be represented in fixed-width machine registers or byte spans.
    let rejected_xsds = [
        // xs:decimal (arbitrary-scale decimal requires BigDecimal).
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="d" type="xs:decimal" dfdl:length="8"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        // xs:integer (unbounded signed integer requires BigInt).
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="i" type="xs:integer" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        // xs:nonNegativeInteger (unbounded unsigned integer requires BigInt).
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="u" type="xs:nonNegativeInteger" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        // Unaligned 20-bit xs:hexBinary (bit length is not a multiple of 8).
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bits"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="h" type="xs:hexBinary" dfdl:length="20"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        // Unaligned 20-bit xs:string (bit length is not a multiple of 8).
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bits"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="s" type="xs:string" dfdl:length="20"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        // 0-byte choice branch (tag via choiceBranchKey on empty sequence lacks a 1-byte wire tag).
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:choice>
                    <xs:sequence dfdl:choiceBranchKey="1"/>
                </xs:choice></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
    ];

    // Assert every case compiles in `SchemaCompiler` but is declined by `JitCompiler::compile`.
    for (idx, xsd) in rejected_xsds.iter().enumerate() {
        // Confirm `dfdl-schema` accepts the schema as valid DFDL first.
        let compiled = compiler.compile_str(xsd).expect("compile rejected schema");
        // Confirm JIT lowering fails closed with `UnsupportedSchema` rather than miscompiling.
        assert!(
            matches!(
                JitCompiler::compile(&compiled, None),
                Err(JitError::UnsupportedSchema(_))
            ),
            "expected UnsupportedSchema for case {idx}"
        );
    }
}

/// Verifies fused 64-bit (`xs:long`) bitfield sign extension, large-blob Cranelift loop
/// lowering, and per-branch minimum wire size reporting on short buffers.
///
/// Covers three distinct edge cases:
/// 1. **12-bit signed `xs:long` in fused 2-byte word**: verifies sign extension from 12 bits
///    into an 8-byte `i64` destination slot (`0xFFE` -> `-2i64`) and bit-exact re-encoding.
/// 2. **2048-byte `xs:hexBinary` blob**: exercises the counted Cranelift byte-copy loop
///    (`ChunkedBytes` loop path) rather than unrolling 256+ IR instructions.
/// 3. **Initiator-dispatched choice short-buffer diagnostics**: verifies that decoding `"L\x01\x02"`
///    (3 bytes) into a branch requiring 9 bytes reports `BufferTooShort { expected: 9, actual: 3 }`,
///    and encoding with discriminant `1` into a 3-byte slice reports `DestinationTooSmall { required: 9, actual: 3 }`.
///
/// # Normative References
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Signed Binary Integers)
/// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Branch Initiators)
#[test]
fn test_p0_jit_fused_long_bitfield_large_loop_and_branch_short_errors() {
    let compiler = SchemaCompiler::compat();

    // 1. Fused 2-byte word containing a 4-bit unsignedByte and a 12-bit xs:long (dst_size = 8).
    // Tests that `FusedBitfields` shifts/sign-extends a 12-bit signed integer into a full 64-bit slot.
    let xsd_long_bf = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" alignmentUnits="bits" representation="binary" lengthKind="explicit" lengthUnits="bits"/>
            <xs:element name="BF">
                <xs:complexType><xs:sequence>
                    <xs:element name="hdr" type="xs:unsignedByte" dfdl:length="4"/>
                    <xs:element name="val" type="xs:long" dfdl:length="12"/>
                </xs:sequence></xs:complexType>
            </xs:element>
        </xs:schema>"#;
    let schema_bf = compiler.compile_str(xsd_long_bf).expect("bf schema");
    let dec_bf = JitCompiler::compile(&schema_bf, None).expect("dec bf");
    let enc_bf = JitCompiler::compile_encoder(&schema_bf, None).expect("enc bf");

    // Decode `[0xAF, 0xFE]` -> `hdr = 0xA` (4 bits) and `val = 0xFFE = -2` (12-bit two's complement -> i64).
    let wire_bf = [0xAFu8, 0xFE]; // hdr = 0xA, val = -2 (0xFFE sign-extended 12-bit)
    let mut dst_bf = vec![0u8; dec_bf.record_size()];
    assert_eq!(dec_bf.decode(&wire_bf, &mut dst_bf).expect("decode bf"), 2);
    // Upper nibble `0xA` fits in `u8`; lower 12 bits `0xFFE` sign-extend to `-2i64`.
    assert_eq!(dec_bf.get_value::<u8>(&dst_bf, "hdr"), Some(0xA));
    assert_eq!(dec_bf.get_value::<i64>(&dst_bf, "val"), Some(-2));

    // Re-encode `i64` `-2` masked to 12 bits back into `[0xAF, 0xFE]`.
    let mut out_bf = vec![0u8; 2];
    assert_eq!(enc_bf.encode(&dst_bf, &mut out_bf).expect("encode bf"), 2);
    assert_eq!(out_bf, wire_bf);

    // 2. Large 2048-byte field exercises Cranelift loop path without IR explosion.
    // Above the unroll threshold, `ChunkedBytes` lowers to a counted 8-byte word loop + tail.
    let xsd_large = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
            <xs:element name="Big">
                <xs:complexType><xs:sequence>
                    <xs:element name="blob" type="xs:hexBinary" dfdl:length="2048"/>
                </xs:sequence></xs:complexType>
            </xs:element>
        </xs:schema>"#;
    let schema_big = compiler.compile_str(xsd_large).expect("big schema");
    let dec_big = JitCompiler::compile(&schema_big, None).expect("dec big");
    let enc_big = JitCompiler::compile_encoder(&schema_big, None).expect("enc big");

    // Construct deterministic 2048-byte test pattern using prime modulus 251.
    let wire_big: Vec<u8> = (0..2048).map(|i| (i % 251) as u8).collect();
    let mut dst_big = vec![0u8; dec_big.record_size()];
    assert_eq!(
        dec_big.decode(&wire_big, &mut dst_big).expect("dec big"),
        2048
    );
    assert_eq!(
        dec_big.get_bytes(&dst_big, "blob"),
        Some(wire_big.as_slice())
    );

    // Verify 2048-byte encode loop reproduces the wire slice identically.
    let mut out_big = vec![0u8; 2048];
    assert_eq!(
        enc_big.encode(&dst_big, &mut out_big).expect("enc big"),
        2048
    );
    assert_eq!(out_big, wire_big);

    // 3. Choice branch short-buffer errors must report the matched/selected branch's min_wire_bytes.
    // `shortBranch` = 1B initiator ('S') + 1B u8 = 2B; `longBranch` = 1B initiator ('L') + 8B u64 = 9B.
    let xsd_choice = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
            <xs:element name="Ch">
                <xs:complexType><xs:sequence><xs:choice>
                    <xs:element name="shortBranch" type="xs:unsignedByte" dfdl:length="1" dfdl:initiator="S"/>
                    <xs:element name="longBranch" type="xs:unsignedLong" dfdl:length="8" dfdl:initiator="L"/>
                </xs:choice></xs:sequence></xs:complexType>
            </xs:element>
        </xs:schema>"#;
    let schema_ch = compiler.compile_str(xsd_choice).expect("choice schema");
    let dec_ch = JitCompiler::compile(&schema_ch, None).expect("dec ch");
    let enc_ch = JitCompiler::compile_encoder(&schema_ch, None).expect("enc ch");
    // Global `min_wire_bytes()` is the minimum across all branches (`shortBranch` = 2 bytes).
    assert_eq!(dec_ch.min_wire_bytes(), 2);

    // Supplying 3 bytes starting with 'L' passes global min (2) and selects `longBranch` (needs 9).
    // The Rust wrapper resolves the active branch's `min_wire_bytes` (9) when constructing `BufferTooShort`.
    let mut dst_ch = vec![0u8; dec_ch.record_size()];
    let err_dec = dec_ch
        .decode(b"L\x01\x02", &mut dst_ch)
        .expect_err("short longBranch");
    assert_eq!(
        err_dec,
        JitError::BufferTooShort {
            expected: 9,
            actual: 3,
        }
    );

    // Selecting discriminant 1 (`longBranch`) on encode into a 3-byte output reports `required: 9`.
    assert!(enc_ch.set_discriminant(&mut dst_ch, 1));
    let mut out_ch = vec![0u8; 3];
    let err_enc = enc_ch
        .encode(&dst_ch, &mut out_ch)
        .expect_err("small out for longBranch");
    assert_eq!(
        err_enc,
        JitError::DestinationTooSmall {
            required: 9,
            actual: 3,
        }
    );
}
