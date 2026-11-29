//! Dumps and compares native vs JIT assembly for FakeTDL TrackMessage.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

use std::fs::File;
use std::io::Write;
use std::process::Command;

use dfdl_benchmark::compile_faketdl_schema;
use dfdl_jit::JitCompiler;

fn disassemble_bytes(bytes: &[u8], name: &str) -> String {
    let mut asm_src = String::new();
    asm_src.push_str(&format!(".text\n.globl _{name}\n.p2align 2\n_{name}:\n"));
    for chunk in bytes.chunks(4) {
        let hex_strs: Vec<String> = chunk.iter().map(|b| format!("0x{b:02x}")).collect();
        asm_src.push_str(&format!("    .byte {}\n", hex_strs.join(", ")));
    }

    let src_path = format!("/tmp/jit_{name}.s");
    let obj_path = format!("/tmp/jit_{name}.o");

    let mut f = File::create(&src_path).expect("create asm file");
    f.write_all(asm_src.as_bytes()).expect("write asm");

    let status = Command::new("clang")
        .args(["-x", "assembler", "-c", &src_path, "-o", &obj_path])
        .status()
        .expect("assemble with clang");
    assert!(status.success());

    let output = Command::new("otool")
        .args(["-tv", &obj_path])
        .output()
        .expect("run otool");
    String::from_utf8_lossy(&output.stdout).to_string()
}

#[test]
fn test_dump_and_compare_assembly() {
    let schema = compile_faketdl_schema("fakeTDL").expect("schema");
    let decoder = JitCompiler::compile(&schema, Some("fakeTDL")).expect("JIT decode compile");
    let encoder = JitCompiler::compile_encoder(&schema, Some("fakeTDL")).expect("JIT encode compile");

    let decode_code = decoder.machine_code();
    let encode_code = encoder.machine_code();

    println!("JIT Decode machine code size: {} bytes", decode_code.len());
    println!("JIT Encode machine code size: {} bytes", encode_code.len());

    let disasm_decode = disassemble_bytes(decode_code, "jit_decode_fakeTDL");
    let disasm_encode = disassemble_bytes(encode_code, "jit_encode_fakeTDL");

    println!("\n=================== JIT DECODE DISASSEMBLY (AArch64) ===================");
    println!("{disasm_decode}");

    println!("\n=================== JIT ENCODE DISASSEMBLY (AArch64) ===================");
    println!("{disasm_encode}");
}
