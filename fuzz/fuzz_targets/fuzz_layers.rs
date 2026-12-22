//! Fuzz target exercising `dfdl_layers` transforms under bounded decompression/decode limits.

#![no_main]

use dfdl_kernel::shared::calendar::tz::{
    effective_tz_offset_minutes_at_hms, resolve_tz_name, CivilDateTime,
};
use dfdl_layers::ais::dearmor_ais_payload_with_bits;
use dfdl_layers::base64::decode_base64_mime_checked;
use dfdl_layers::byteswap::{swap_four_bytes, swap_two_bytes};
use dfdl_layers::gzip::{gzip_decompress_with_limit, try_gzip_compress};
use dfdl_layers::linefold::try_unfold_imf;
use libfuzzer_sys::fuzz_target;

/// Upper bound (256 KiB) guarding against gzip/base64 amplification bombs during fuzzing.
const MAX_LAYER_OUTPUT: usize = 256 * 1024;
/// Upper bound (64 KiB) for fuzzing `try_gzip_compress` unparse round-trips.
const MAX_COMPRESS_INPUT: usize = 64 * 1024;

fuzz_target!(|data: &[u8]| {
    let _ = gzip_decompress_with_limit(data, MAX_LAYER_OUTPUT);
    let _ = decode_base64_mime_checked(data, MAX_LAYER_OUTPUT);
    let _ = try_unfold_imf(data);
    let _ = dearmor_ais_payload_with_bits(data);
    let mut buf2 = data.to_vec();
    swap_two_bytes(&mut buf2);
    let mut buf4 = data.to_vec();
    swap_four_bytes(&mut buf4);

    // Exercise `miniz_oxide` unparse boundary (`AUD-F18`).
    if data.len() <= MAX_COMPRESS_INPUT {
        let level = data.first().copied().unwrap_or(6) % 10;
        if let Ok(gz) = try_gzip_compress(data, level) {
            if let Ok((plain, consumed)) = gzip_decompress_with_limit(&gz, MAX_LAYER_OUTPUT) {
                assert_eq!(consumed, gz.len());
                assert_eq!(plain, data);
            }
        }
    }

    // Exercise `jiff` TZ lookup boundary without host env/FS reads (`AUD-F18`).
    if let Ok(tz_str) = core::str::from_utf8(data) {
        if resolve_tz_name(tz_str).is_some() {
            let dt = CivilDateTime {
                year: 2026,
                month: 6,
                day: 15,
                hour: 12,
                minute: 0,
                second: 0,
            };
            let _ = effective_tz_offset_minutes_at_hms(tz_str, dt, true, false);
        }
    }
});
