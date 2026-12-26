//! Dumps and compares native vs JIT assembly for FakeTDL TrackMessage.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

#[cfg(target_os = "macos")]
use std::fs::File;
#[cfg(target_os = "macos")]
use std::io::Write;
#[cfg(target_os = "macos")]
use std::process::Command;

use dfdl_benchmark::compile_faketdl_schema;
use dfdl_jit::{JitCompiler, JitError};
use dfdl_schema::SchemaCompiler;

const JIT_FAKETDL_TRACK_XSD: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
    <dfdl:format representation="binary" byteOrder="bigEndian" alignment="1"
                 alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                 encoding="ISO-8859-1" lengthUnits="bytes" binaryNumberRep="binary"
                 binaryFloatRep="ieee" binaryBooleanFalseRep="0" binaryBooleanTrueRep=""
                 fillByte="X" lengthKind="implicit"/>
    <xs:element name="fakeTDL">
        <xs:complexType>
            <xs:sequence>
                <xs:choice dfdl:choiceDispatchKey="{ xs:string(dfdlx:lookAhead(0, 8)) }">
                    <xs:element name="track" dfdl:choiceBranchKey="84" dfdl:initiator="T">
                        <xs:complexType>
                            <xs:sequence>
                                <xs:element name="source" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="5"/>
                                <xs:element name="sendTime" type="xs:hexBinary" dfdl:lengthKind="explicit" dfdl:length="3"/>
                                <xs:element name="mustAck" type="xs:boolean" dfdl:lengthKind="explicit" dfdl:length="1"/>
                                <xs:element name="messageID" type="xs:unsignedInt"/>
                                <xs:element name="sourceLat" type="xs:float"/>
                                <xs:element name="sourceLon" type="xs:float"/>
                                <xs:element name="sourceElev" type="xs:short"/>
                                <xs:element name="trackNum" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="5"/>
                                <xs:element name="time" type="xs:hexBinary" dfdl:lengthKind="explicit" dfdl:length="3"/>
                                <xs:element name="lat" type="xs:float"/>
                                <xs:element name="lon" type="xs:float"/>
                                <xs:element name="elev" type="xs:short"/>
                                <xs:element name="pointType" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1"/>
                                <xs:element name="quality" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1"/>
                                <xs:element name="course" type="xs:unsignedShort"/>
                                <xs:element name="speed" type="xs:unsignedShort"/>
                            </xs:sequence>
                        </xs:complexType>
                    </xs:element>
                </xs:choice>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

#[cfg(target_os = "macos")]
fn disassemble_bytes(bytes: &[u8], name: &str) -> String {
    let mut asm_src = String::new();
    asm_src.push_str(&format!(".text\n.globl _{name}\n.p2align 2\n_{name}:\n"));
    for chunk in bytes.chunks(4) {
        let hex_strs: Vec<String> = chunk.iter().map(|b| format!("0x{b:02x}")).collect();
        asm_src.push_str(&format!("    .byte {}\n", hex_strs.join(", ")));
    }

    let tmp_dir = std::env::temp_dir();
    let src_path = tmp_dir.join(format!("jit_{name}.s"));
    let obj_path = tmp_dir.join(format!("jit_{name}.o"));

    let mut f = File::create(&src_path).expect("create asm file");
    f.write_all(asm_src.as_bytes()).expect("write asm");

    let status = Command::new("clang")
        .args(["-x", "assembler", "-c"])
        .arg(&src_path)
        .arg("-o")
        .arg(&obj_path)
        .status()
        .expect("assemble with clang");
    assert!(status.success());

    let output = Command::new("otool")
        .arg("-tv")
        .arg(&obj_path)
        .output()
        .expect("run otool");
    let _ = std::fs::remove_file(&src_path);
    let _ = std::fs::remove_file(&obj_path);
    String::from_utf8_lossy(&output.stdout).to_string()
}

#[test]
fn test_dump_and_compare_assembly() {
    let full_schema = compile_faketdl_schema("fakeTDL").expect("schema");
    assert!(matches!(
        JitCompiler::compile(&full_schema, Some("fakeTDL")),
        Err(JitError::UnsupportedSchema(_))
    ));

    let schema = SchemaCompiler::compat()
        .compile_str(JIT_FAKETDL_TRACK_XSD)
        .expect("jit track schema");
    let decoder = JitCompiler::compile(&schema, Some("fakeTDL")).expect("JIT decode compile");
    let encoder =
        JitCompiler::compile_encoder(&schema, Some("fakeTDL")).expect("JIT encode compile");

    let decode_code = decoder.machine_code();
    let encode_code = encoder.machine_code();
    assert!(
        !decode_code.is_empty(),
        "JIT decode machine code must be non-empty"
    );
    assert!(
        !encode_code.is_empty(),
        "JIT encode machine code must be non-empty"
    );

    println!("JIT Decode machine code size: {} bytes", decode_code.len());
    println!("JIT Encode machine code size: {} bytes", encode_code.len());

    #[cfg(target_os = "macos")]
    {
        let disasm_decode = disassemble_bytes(decode_code, "jit_decode_fakeTDL");
        let disasm_encode = disassemble_bytes(encode_code, "jit_encode_fakeTDL");

        println!("\n=================== JIT DECODE DISASSEMBLY (macOS otool) ===================");
        println!("{disasm_decode}");

        println!("\n=================== JIT ENCODE DISASSEMBLY (macOS otool) ===================");
        println!("{disasm_encode}");
    }
}
