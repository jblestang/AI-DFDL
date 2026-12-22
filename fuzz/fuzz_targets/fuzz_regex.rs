//! Fuzz target exercising `dfdl_regex::DfdlRegex` compilation and bounded VM execution.

#![no_main]

use dfdl_regex::{CompileOptions, DfdlRegex};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // Split arbitrary bytes into `(pattern, haystack)` on the first NUL separator.
    let Some(sep) = data.iter().position(|&b| b == 0) else {
        return;
    };
    let (Ok(pattern), Ok(haystack)) = (
        core::str::from_utf8(data.get(..sep).unwrap_or(&[])),
        core::str::from_utf8(data.get(sep.saturating_add(1)..).unwrap_or(&[])),
    ) else {
        return;
    };
    // Enforce tight ReDoS step and stack caps per fuzz execution.
    let mut opts = CompileOptions::default();
    opts.max_nesting_depth = 32;
    opts.max_steps = 50_000;
    opts.max_backtrack_frames = 4_096;
    if let Ok(re) = DfdlRegex::with_options(pattern, opts) {
        let _ = re.try_is_match(haystack);
        let _ = re.try_is_match_at_start(haystack);
    }
    // Exercise `regex-syntax` property resolution boundary directly (`AUD-F18`).
    let _ = dfdl_regex::unicode::resolve_unicode_property(pattern, false, 0);
});
