//! Fuzz target exercising `dfdl_schema::SchemaCompiler` on arbitrary UTF-8 schema text.

#![no_main]

use dfdl_schema::SchemaCompiler;
use dfdl_xml::XmlReaderLimits;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(xsd) = core::str::from_utf8(data) else {
        return;
    };
    // Bound XML nesting/size and skip lengths while compiling untrusted XSDs.
    let xml_limits = XmlReaderLimits {
        max_depth: 64,
        max_attributes: 64,
        max_token_length: 4096,
        max_entity_expansion_bytes: 64 * 1024,
        strict_namespaces: true,
    };
    let mut compiler = SchemaCompiler::with_limits(xml_limits);
    compiler.max_skip_length_in_bytes = 256;
    // Any compilation result (`Ok` or `Err`) is valid; panics are failures.
    let _ = compiler.compile_str(xsd);
});
