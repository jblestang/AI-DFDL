//! Fuzz target exercising `dfdl_xml::XmlReader` with bounded resource limits.

#![no_main]

use dfdl_xml::{XmlReader, XmlReaderLimits};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // Reject non-UTF-8 inputs cleanly; XML pull parsing operates on UTF-8 slices.
    let Ok(text) = core::str::from_utf8(data) else {
        return;
    };
    let limits = XmlReaderLimits {
        max_depth: 64,
        max_attributes: 64,
        max_token_length: 4096,
        max_entity_expansion_bytes: 64 * 1024,
        strict_namespaces: true,
    };
    // Drain all events up to a fixed cap so pathological streams terminate quickly.
    let mut reader = XmlReader::with_limits(text, limits);
    for _ in 0..10_000 {
        match reader.next_event() {
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => break,
        }
    }
});
