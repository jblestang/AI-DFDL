//! `dfdl-pcap-gen` CLI: DFDL-driven PCAP capture generator.
//!
//! Command-line tool to synthesize valid and anomalous PCAP captures
//! from any compiled DFDL schema for parser fuzzing, conformance testing,
//! and dissector validation (e.g., Wireshark).
//!
//! # Architecture Role
//!
//! This binary is the CLI frontend to the `dfdl-payload-generator` library crate.
//! It executes a four-stage pipeline:
//! 1. **Schema Compilation**: Reads a user-supplied `.dfdl.xsd` / `.xsd` file and
//!    compiles it with `SchemaCompiler::compile_str_with_root`, or falls back to the
//!    built-in NATO STANAG 5602 (SIMPLE) schema via `compile_simple_schema`.
//! 2. **Generator & Budget Configuration**: Analyzes schema choice branches,
//!    enumerations, and bounded fields; applies deterministic seeding (`--seed`),
//!    optional message-count caps (`--count`), total PCAP byte budgets (`--max-size`),
//!    and per-payload size caps (`--max-payload-size`).
//! 3. **Network Framing Setup**: Configures Ethernet MACs, IPv4 endpoints, and
//!    either UDP (`TransportProtocol::Udp`) or raw (`TransportProtocol::Raw`) framing.
//! 4. **Payload Synthesis & PCAP Emission**: Emits `valid`, `exhaustive`, `syntax`,
//!    or `semantic` test suites into a standard PCAP file and prints a structured
//!    `GenerationReport` summary with budget diagnostics.
//!
//! # Key Invariants
//!
//! - **Determinism**: Identical schema, CLI options, and `--seed` values produce
//!   identical packet sequences and byte streams.
//! - **Safe Size Parsing**: Human-readable byte limits (`K`/`KB`, `M`/`MB`, `G`/`GB`)
//!   scale by powers of `1024` and reject negative, `NaN`, infinite, or `usize`-overflowing
//!   inputs before reaching generator limits.
//! - **Conditional Wire Fixup**: `stanag5602_wire_fixup` is attached *only* when using
//!   the built-in STANAG 5602 schema so custom user schemas are never mutated post-unparse.
//! - **Strict Budget Accounting**: When `--max-size` is smaller than the minimum framed
//!   packet size, 0 packets are emitted and actionable guidance is printed to `stderr`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) — DFDL Schema
//!   Components and representation properties.
//! - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) — Infoset
//!   unparsing and wire serialization semantics.
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) — Framing,
//!   delimiters, and length properties exercised by `syntax` anomalies.
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) — `xs:choice`
//!   branches and dispatch keys exercised by `WrongDispatchKey`.
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Datatype facets and
//!   enumerations exercised by `semantic` anomalies.

use std::env;
use std::fs::{self, File};
use std::io::Read;
use std::net::Ipv4Addr;
use std::path::Path;
use std::process::ExitCode;

use dfdl_payload_generator::{
    stanag5602_wire_fixup, GenerationLimits, NetworkConfig, PayloadGenerator, SyntaxAnomaly,
    TransportProtocol,
};
use dfdl_schema::compiler::SchemaCompiler;

/// Embedded NATO STANAG 5602 (SIMPLE) DFDL schema used when `--schema` is omitted.
const STANAG5602_SIMPLE_DFDL_XSD: &str =
    include_str!("../../dfdl-example/schemas/stanag5602_simple.dfdl.xsd");
/// Embedded Link 16 / STANAG 5516 (TADIL J) schema referenced by `<xs:include>`.
const LINK16_DFDL_XSD: &str = include_str!("../../dfdl-example/schemas/link16.dfdl.xsd");
/// Embedded STANAG 5602 Control & Management schema referenced by `<xs:include>`.
const STANAG5602_CONTROL_DFDL_XSD: &str =
    include_str!("../../dfdl-example/schemas/stanag5602_control.dfdl.xsd");

/// Compiles the built-in STANAG 5602 (SIMPLE) schema using in-memory `<xs:include>` resolution
/// so the CLI tool does not take a production dependency on the `dfdl-example` crate.
fn compile_simple_schema(
    root_element: Option<&str>,
) -> dfdl_core::DFDLResult<dfdl_sir::SemanticSchema> {
    let compiler = SchemaCompiler::new();
    let root = root_element.unwrap_or("SimplePacket");
    compiler.compile_str_with_resolver_and_root(
        STANAG5602_SIMPLE_DFDL_XSD,
        |loc: &str| {
            if loc == "link16.dfdl.xsd" || loc.ends_with("/link16.dfdl.xsd") {
                Some(String::from(LINK16_DFDL_XSD))
            } else if loc == "stanag5602_control.dfdl.xsd"
                || loc.ends_with("/stanag5602_control.dfdl.xsd")
            {
                Some(String::from(STANAG5602_CONTROL_DFDL_XSD))
            } else {
                None
            }
        },
        Some(root),
    )
}

/// Prints the CLI usage banner, supported options, defaults, and examples to `stdout`.
///
/// Displays all flags accepted by `main` (`--schema`, `--root`, `--output`, `--mode`,
/// `--count`, `--max-size`, `--max-payload-size`, `--seed`, `--transport`, `--port`,
/// `--src-ip`, `--dst-ip`, `--src-mac`, `--dst-mac`, and `--help`), along with
/// built-in STANAG 5602 defaults (UDP port `5602`, `valid` mode, seed `42`).
///
/// # Arguments
///
/// Takes no arguments and reads no environment state.
///
/// # Returns
///
/// Returns `()` after writing the formatted help text to standard output.
///
/// # Normative References
///
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) — DFDL schema
///   input model referenced by `--schema` and `--root`.
fn print_help() {
    // Keep the help block aligned with the flag match arms in `main()`.
    println!(
        r#"dfdl-pcap-gen: DFDL-driven PCAP Capture Generator

USAGE:
    dfdl-pcap-gen [OPTIONS]

OPTIONS:
    --schema <PATH>            Path to DFDL schema XML file (.dfdl.xsd or .xsd).
                               If omitted, defaults to built-in NATO STANAG 5602 SIMPLE schema.
    --root <NAME>              Root element name in schema (e.g. SimplePacket, SimpleTerminalStatus).
    --output, -o <PATH>        Output PCAP capture file path (default: capture.pcap).
    --mode <MODE>              Payload generation mode:
                                 valid       - Exclusively valid packets (default)
                                 exhaustive  - Comprehensive suite (valid + syntax + semantic)
                                 syntax      - Syntactic anomalies only (truncation, length, bits)
                                 semantic    - Semantic anomalies only (facets, enums, keys)
    --count, -n <COUNT>        Number of packets to generate (default: 10 for 'valid',
                               full suite for 'exhaustive'/'syntax'/'semantic').
                               In 'exhaustive' mode, cycles the test matrix up to COUNT.
    --max-size <SIZE>          Strict maximum total generated PCAP file size in bytes (e.g. 102400, 1.5MB, 500KB).
    --max-payload-size <SIZE>  Maximum allowed size in bytes for an individual payload (e.g. 200, 1KB).
    --seed <SEED>              PRNG seed for deterministic reproducibility (default: 42).
    --transport <PROTO>        Transport encapsulation: 'udp' (default) or 'raw'.
    --port <PORT>              UDP source and destination port (default: 5602).
    --src-ip <IP>              Source IPv4 address (default: 192.168.1.10).
    --dst-ip <IP>              Destination IPv4 address (default: 192.168.1.20).
    --src-mac <MAC>            Source MAC address in hex (default: 00:1A:2B:3C:4D:5E).
    --dst-mac <MAC>            Destination MAC address in hex (default: 00:50:56:C0:00:01).
    --help, -h                 Print this help documentation.

EXAMPLES:
    # 1. Generate 10 valid UDP packets on port 5602
    dfdl-pcap-gen -o valid.pcap -n 10

    # 2. Generate an exhaustive anomaly test matrix
    dfdl-pcap-gen --mode exhaustive -o anomalies.pcap

    # 3. Enforce a strict max capture size of 100 KB
    dfdl-pcap-gen -o budgeted.pcap -n 50 --max-size 102400

    # 4. Generate 5000 exhaustive packets cycling under a budget
    dfdl-pcap-gen --mode exhaustive -o budgeted.pcap -n 5000 --max-size 500000

    # 5. Restrict individual payload size and total capture size
    dfdl-pcap-gen -o budgeted.pcap -n 5000 --max-payload-size 500 --max-size 50000

    # 6. Generate from a custom DFDL schema
    dfdl-pcap-gen --schema my_protocol.dfdl.xsd --root MyMessage -o custom.pcap
"#
    );
}

/// Parses a 6-octet IEEE 802 MAC address string into a fixed `[u8; 6]` array.
///
/// Accepts both colon-delimited (`00:1A:2B:3C:4D:5E`) and hyphen-delimited
/// (`00-1A-2B-3C-4D-5E`) hexadecimal byte notations, trimming optional whitespace
/// around individual octets.
///
/// # Arguments
///
/// * `s` - Input MAC address string expected to contain 6 hex octets separated by
///   `:` or `-`.
///
/// # Returns
///
/// * `Some([u8; 6])` in canonical network transmission order if all 6 segments
///   parse as base-16 `u8` values.
/// * `None` if the segment count is not `6` or any segment contains invalid hex digits
///   or overflows `u8` (`0x00..=0xFF`).
///
/// # Examples
///
/// ```text
/// parse_mac("00:1A:2B:3C:4D:5E") -> Some([0x00, 0x1A, 0x2B, 0x3C, 0x4D, 0x5E])
/// parse_mac("00-50-56-C0-00-01") -> Some([0x00, 0x50, 0x56, 0xC0, 0x00, 0x01])
/// parse_mac("00:1A:2B")          -> None
/// ```
fn parse_mac(s: &str) -> Option<[u8; 6]> {
    // Split on either standard colon or Windows-style hyphen delimiters.
    let parts: Vec<&str> = s.split([':', '-']).collect();
    // Require an exact 6-octet Ethernet MAC length (EUI-48).
    if parts.len() != 6 {
        return None;
    }
    let mut mac = [0u8; 6];
    // Parse each trimmed segment as a base-16 byte, failing fast on invalid octets.
    for (slot, p) in mac.iter_mut().zip(parts.iter()) {
        *slot = u8::from_str_radix(p.trim(), 16).ok()?;
    }
    Some(mac)
}

/// Parses a dotted-quad IPv4 address string into a 4-byte `[u8; 4]` octet array.
///
/// Delegates validation to `std::net::Ipv4Addr` so leading/trailing garbage,
/// out-of-range octets (`> 255`), and non-IPv4 addresses (such as IPv6 literals) are
/// rejected consistently.
///
/// # Arguments
///
/// * `s` - Dotted-decimal IPv4 string (e.g., `"192.168.1.10"`).
///
/// # Returns
///
/// * `Some([u8; 4])` in network byte order (big-endian) on success.
/// * `None` if `s` is not a valid IPv4 address.
///
/// # Examples
///
/// ```text
/// parse_ip("192.168.1.10") -> Some([192, 168, 1, 10])
/// parse_ip("256.0.0.1")    -> None
/// parse_ip("::1")          -> None
/// ```
fn parse_ip(s: &str) -> Option<[u8; 4]> {
    // Use stdlib IPv4 parser for strict dotted-quad validation.
    let ip: Ipv4Addr = s.parse().ok()?;
    Some(ip.octets())
}

/// Multiplies a non-negative finite floating-point quantity by a unit scale factor and
/// safely converts the result to `usize`.
///
/// Guards against `NaN`, +/-infinity, negative values, and post-scaling overflow beyond
/// `usize::MAX` so float-to-integer truncation cannot silently saturate or produce
/// bogus byte budgets.
///
/// # Arguments
///
/// * `val` - Unscaled numeric magnitude (must be finite and `>= 0.0`).
/// * `multiplier` - Unit scale factor in bytes (e.g., `1024.0` for KiB/KB).
///
/// # Returns
///
/// * `Some(usize)` containing the truncated byte count when `val * multiplier` is
///   finite and within `[0.0, usize::MAX as f64]`.
/// * `None` if either input check or scaled range check fails.
///
/// # Precision Note
///
/// Casting `f64` to `usize` truncates any fractional byte remainder toward zero after
/// verifying the scaled value fits cleanly within `[0.0, usize::MAX as f64]`.
fn scale_float_to_usize(val: f64, multiplier: f64) -> Option<usize> {
    // Reject NaN, infinities, and negative sizes before scaling.
    if !val.is_finite() || val < 0.0 {
        return None;
    }
    let scaled = val * multiplier;
    // Verify the scaled product remains finite and representable as `usize` (prevent saturation).
    if !scaled.is_finite() || scaled < 0.0 || scaled > (usize::MAX as f64) {
        return None;
    }
    Some(scaled as usize)
}

/// Parses a human-readable size string (e.g. "1200", "500KB", "1.5MB", "2GB") into bytes.
///
/// Supports case-insensitive binary prefixes (`k`/`kb` = 1024, `m`/`mb` = 1024^2,
/// `g`/`gb` = 1024^3) with fractional decimal values, as well as exact integer counts
/// with an optional `b` suffix or no suffix.
///
/// # Arguments
///
/// * `s` - Raw CLI size string; surrounding whitespace is ignored.
///
/// # Returns
///
/// * `Some(usize)` representing the size in bytes.
/// * `None` if `s` is empty, malformed, negative, non-finite (`NaN`/`inf`), or
///   overflows `usize`.
///
/// # Examples
///
/// ```text
/// parse_byte_size("1024")  -> Some(1024)
/// parse_byte_size("500B")  -> Some(500)
/// parse_byte_size("1.5KB") -> Some(1536)
/// parse_byte_size("2MB")   -> Some(2_097_152)
/// parse_byte_size("-1KB")  -> None
/// ```
fn parse_byte_size(s: &str) -> Option<usize> {
    let trimmed = s.trim();
    // Empty or whitespace-only strings are never valid byte counts.
    if trimmed.is_empty() {
        return None;
    }
    // Normalize case once so suffix matching handles `kb`, `KB`, `Kb`, etc. uniformly.
    let lower = trimmed.to_lowercase();
    if let Some(num_str) = lower.strip_suffix("kb").or_else(|| lower.strip_suffix('k')) {
        // Parse fractional kilobytes and scale by 1024 bytes.
        let val: f64 = num_str.trim().parse().ok()?;
        scale_float_to_usize(val, 1024.0)
    } else if let Some(num_str) = lower.strip_suffix("mb").or_else(|| lower.strip_suffix('m')) {
        // Parse fractional megabytes and scale by 1024 * 1024 bytes.
        let val: f64 = num_str.trim().parse().ok()?;
        scale_float_to_usize(val, 1024.0 * 1024.0)
    } else if let Some(num_str) = lower.strip_suffix("gb").or_else(|| lower.strip_suffix('g')) {
        // Parse fractional gigabytes and scale by 1024^3 bytes.
        let val: f64 = num_str.trim().parse().ok()?;
        scale_float_to_usize(val, 1024.0 * 1024.0 * 1024.0)
    } else if let Some(num_str) = lower.strip_suffix('b') {
        // Plain byte suffix requires an exact integer without fractional parts.
        num_str.trim().parse::<usize>().ok()
    } else {
        // Unsuffixed values default to exact integer byte counts.
        trimmed.parse::<usize>().ok()
    }
}

/// Consumes the required value argument immediately following a value-taking CLI flag.
///
/// Centralizes missing-argument error reporting so every option flag produces a uniform
/// diagnostic on `stderr` when invoked at the end of `argv` without a value.
///
/// # Arguments
///
/// * `args` - Mutable iterator over remaining command-line argument tokens.
/// * `flag` - Exact flag token (e.g., `"--schema"` or `"-o"`) used in error messages.
///
/// # Returns
///
/// * `Ok(String)` containing the next argument token.
///
/// # Errors
///
/// * `Err(())` if `args` is exhausted; prints `"Missing value for option '<flag>'"` to
///   `stderr` before returning.
fn next_arg_value(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, ()> {
    // Emit a consistent missing-value diagnostic if the iterator has no next token.
    let Some(val) = args.next() else {
        eprintln!("Missing value for option '{flag}'");
        return Err(());
    };
    Ok(val)
}

/// Reads a schema file up to `max_bytes` to prevent unbounded memory allocation (`AUD-H20`).
fn read_schema_file_bounded(path: &Path, max_bytes: usize) -> Result<String, String> {
    let file = File::open(path)
        .map_err(|e| format!("Error reading schema file '{}': {}", path.display(), e))?;
    let cap = (max_bytes as u64).saturating_add(1);
    let mut buf = Vec::new();
    file.take(cap)
        .read_to_end(&mut buf)
        .map_err(|e| format!("Error reading schema file '{}': {}", path.display(), e))?;
    if buf.len() > max_bytes {
        return Err(format!(
            "Error reading schema file '{}': exceeds maximum size of {} bytes",
            path.display(),
            max_bytes
        ));
    }
    String::from_utf8(buf).map_err(|e| {
        format!(
            "Error decoding schema file '{}' as UTF-8: {}",
            path.display(),
            e
        )
    })
}

/// Resolves an `<xs:include>`/`<xs:import>` strictly inside `canonical_dir` with a bounded read (`AUD-H20`).
fn resolve_schema_include_contained(
    canonical_dir: Option<&Path>,
    schema_dir: &Path,
    loc: &str,
    max_bytes: usize,
) -> Option<String> {
    let loc_path = Path::new(loc);
    if loc_path.is_absolute()
        || loc_path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return None;
    }
    let root = canonical_dir?;
    let canonical = fs::canonicalize(schema_dir.join(loc_path)).ok()?;
    if !canonical.starts_with(root) {
        return None;
    }
    read_schema_file_bounded(&canonical, max_bytes).ok()
}

/// Entry point for the `dfdl-pcap-gen` CLI binary.
///
/// Parses command-line options, compiles the target DFDL schema (or the built-in
/// NATO STANAG 5602 SIMPLE schema when `--schema` is omitted), configures generation
/// limits and network encapsulation, emits the requested PCAP capture, and prints a
/// summary report with budget diagnostics.
///
/// # Arguments
///
/// Reads process arguments via `std::env::args` (skipping `argv[0]`).
///
/// # Returns
///
/// * `ExitCode::SUCCESS` when `--help`/`-h` is printed or the PCAP capture is written.
/// * `ExitCode::FAILURE` on missing/invalid CLI flags, schema file I/O errors,
///   schema compilation failures, unknown `--mode` values, or PCAP emission errors.
///
/// # Modes
///
/// - `valid`: Emits `count` schema-compliant packets (default `10`).
/// - `exhaustive`: Emits the complete valid + syntactic + semantic anomaly matrix once,
///   or cycles it up to `--count` packets when `--count` is specified.
/// - `syntax`: Synthesizes targeted framing/length/alignment/dispatch anomalies
///   (`Truncated`, `TrailingGarbage`, `DeclaredLengthMismatch`, `BitMisaligned`,
///   and per-choice `WrongDispatchKey`) and writes them once or cycled to `--count`.
/// - `semantic`: Extracts `PayloadMode::SemanticAnomaly` entries from the exhaustive
///   suite (facet, enum, and boundary violations) and writes them once or cycled to `--count`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) — DFDL schema
///   compilation and root element resolution.
/// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) — Unparsing
///   infosets into physical wire representations.
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) — Length and
///   framing invariants mutated in `syntax` anomaly mode.
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) — Choice
///   dispatch keys targeted by `SyntaxAnomaly::WrongDispatchKey`.
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Facet and
///   enumeration constraints mutated in `semantic` anomaly mode.
fn main() -> ExitCode {
    // Default CLI configuration: built-in STANAG 5602 schema, UDP port 5602, deterministic seed 42.
    let mut schema_path: Option<String> = None;
    let mut root_name: Option<String> = None;
    let mut output_path = String::from("capture.pcap");
    let mut mode = String::from("valid");
    // Default count applies to `valid` mode; anomaly modes emit full matrix once unless overridden.
    let mut count: usize = 10;
    let mut count_explicitly_set = false;
    let mut max_total_size: Option<usize> = None;
    let mut max_payload_size: Option<usize> = None;
    let mut seed: u64 = 42;
    let mut transport_name = String::from("udp");
    let mut port: u16 = 5602;
    // RFC 1918 lab defaults and locally administered / VMware OUI example MAC addresses.
    let mut src_ip = [192, 168, 1, 10];
    let mut dst_ip = [192, 168, 1, 20];
    let mut src_mac = [0x00, 0x1A, 0x2B, 0x3C, 0x4D, 0x5E];
    let mut dst_mac = [0x00, 0x50, 0x56, 0xC0, 0x00, 0x01];

    // Parse argv sequentially, skipping the binary executable path at index 0.
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            // Short-circuit immediately on help flags without touching the filesystem.
            "--help" | "-h" => {
                print_help();
                return ExitCode::SUCCESS;
            }
            // Optional path to external `.dfdl.xsd` or `.xsd` schema file.
            "--schema" => {
                let Ok(val) = next_arg_value(&mut args, "--schema") else {
                    return ExitCode::FAILURE;
                };
                schema_path = Some(val);
            }
            // Optional global root element override (defaults to `SimplePacket` for built-in schema).
            "--root" => {
                let Ok(val) = next_arg_value(&mut args, "--root") else {
                    return ExitCode::FAILURE;
                };
                root_name = Some(val);
            }
            // Destination PCAP file path on disk.
            "--output" | "-o" => {
                let Ok(val) = next_arg_value(&mut args, &arg) else {
                    return ExitCode::FAILURE;
                };
                output_path = val;
            }
            // Case-insensitive payload synthesis mode; validated later at dispatch time.
            "--mode" => {
                let Ok(val) = next_arg_value(&mut args, "--mode") else {
                    return ExitCode::FAILURE;
                };
                mode = val.to_lowercase();
            }
            // Explicit packet/cycle count; distinguishes user request from default `count = 10`.
            "--count" | "-n" => {
                let Ok(val) = next_arg_value(&mut args, &arg) else {
                    return ExitCode::FAILURE;
                };
                let Ok(c) = val.parse::<usize>() else {
                    eprintln!("Invalid integer for {arg}: '{val}'");
                    return ExitCode::FAILURE;
                };
                count = c;
                count_explicitly_set = true;
            }
            // Cumulative PCAP byte budget (includes global 24-byte and per-packet 16-byte headers).
            "--max-size" => {
                let Ok(val) = next_arg_value(&mut args, "--max-size") else {
                    return ExitCode::FAILURE;
                };
                let Some(parsed) = parse_byte_size(&val) else {
                    eprintln!("Invalid byte size for --max-size: '{val}'");
                    return ExitCode::FAILURE;
                };
                max_total_size = Some(parsed);
            }
            // Per-payload truncation cap applied before network/PCAP header encapsulation.
            "--max-payload-size" => {
                let Ok(val) = next_arg_value(&mut args, "--max-payload-size") else {
                    return ExitCode::FAILURE;
                };
                let Some(parsed) = parse_byte_size(&val) else {
                    eprintln!("Invalid byte size for --max-payload-size: '{val}'");
                    return ExitCode::FAILURE;
                };
                max_payload_size = Some(parsed);
            }
            // 64-bit PRNG seed ensuring reproducible payload synthesis across runs.
            "--seed" => {
                let Ok(val) = next_arg_value(&mut args, "--seed") else {
                    return ExitCode::FAILURE;
                };
                let Ok(s) = val.parse::<u64>() else {
                    eprintln!("Invalid integer for --seed: '{val}'");
                    return ExitCode::FAILURE;
                };
                seed = s;
            }
            // Validate transport early so invalid protocols fail before schema compilation.
            "--transport" => {
                let Ok(val) = next_arg_value(&mut args, "--transport") else {
                    return ExitCode::FAILURE;
                };
                let lowered = val.to_lowercase();
                if !matches!(lowered.as_str(), "udp" | "raw") {
                    eprintln!("Invalid --transport '{val}'. Expected 'udp' or 'raw'.");
                    return ExitCode::FAILURE;
                }
                transport_name = lowered;
            }
            // Symmetric UDP source and destination port (`u16` range 0..=65535).
            "--port" => {
                let Ok(val) = next_arg_value(&mut args, "--port") else {
                    return ExitCode::FAILURE;
                };
                let Ok(p) = val.parse::<u16>() else {
                    eprintln!("Invalid UDP port for --port: '{val}'");
                    return ExitCode::FAILURE;
                };
                port = p;
            }
            // Source IPv4 endpoint for Ethernet/IPv4/UDP encapsulation.
            "--src-ip" => {
                let Ok(val) = next_arg_value(&mut args, "--src-ip") else {
                    return ExitCode::FAILURE;
                };
                let Some(ip) = parse_ip(&val) else {
                    eprintln!("Invalid IPv4 address for --src-ip: '{val}'");
                    return ExitCode::FAILURE;
                };
                src_ip = ip;
            }
            // Destination IPv4 endpoint for Ethernet/IPv4/UDP encapsulation.
            "--dst-ip" => {
                let Ok(val) = next_arg_value(&mut args, "--dst-ip") else {
                    return ExitCode::FAILURE;
                };
                let Some(ip) = parse_ip(&val) else {
                    eprintln!("Invalid IPv4 address for --dst-ip: '{val}'");
                    return ExitCode::FAILURE;
                };
                dst_ip = ip;
            }
            // Source 6-octet Ethernet MAC address.
            "--src-mac" => {
                let Ok(val) = next_arg_value(&mut args, "--src-mac") else {
                    return ExitCode::FAILURE;
                };
                let Some(mac) = parse_mac(&val) else {
                    eprintln!("Invalid MAC address for --src-mac: '{val}'");
                    return ExitCode::FAILURE;
                };
                src_mac = mac;
            }
            // Destination 6-octet Ethernet MAC address.
            "--dst-mac" => {
                let Ok(val) = next_arg_value(&mut args, "--dst-mac") else {
                    return ExitCode::FAILURE;
                };
                let Some(mac) = parse_mac(&val) else {
                    eprintln!("Invalid MAC address for --dst-mac: '{val}'");
                    return ExitCode::FAILURE;
                };
                dst_mac = mac;
            }
            // Reject unrecognized options rather than silently ignoring typos.
            unknown => {
                eprintln!("Unknown argument: {unknown}");
                eprintln!("Run with --help for usage information.");
                return ExitCode::FAILURE;
            }
        }
    }

    println!("==================================================================");
    println!(" dfdl-pcap-gen: DFDL PCAP Capture Generator                       ");
    println!("==================================================================");

    // 1. Compile schema
    // Custom schema files are read as UTF-8 XML and compiled with an optional root override;
    // when omitted, compile the embedded STANAG 5602 SIMPLE schema defaulting to `SimplePacket`.
    let compiled_schema = if let Some(ref path) = schema_path {
        println!("[1/4] Loading DFDL schema from '{}'...", path);
        let max_schema_bytes = dfdl_core::limits::ResourceLimits::default().max_schema_bytes;
        // Load raw DFDL XSD source from disk with bounded read (`AUD-H20`).
        let xml_content = match read_schema_file_bounded(Path::new(path), max_schema_bytes) {
            Ok(content) => content,
            Err(msg) => {
                eprintln!("{}", msg);
                return ExitCode::FAILURE;
            }
        };
        // Compile the schema XML into the semantic IR, resolving `<xs:include>`/`<xs:import>`
        // strictly inside the schema file's canonical parent directory (`AUD-017`, `AUD-H20`).
        let compiler = SchemaCompiler::new();
        let schema_dir = Path::new(path)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let canonical_dir = fs::canonicalize(schema_dir).ok();
        match compiler.compile_str_with_resolver_and_root(
            &xml_content,
            |loc: &str| {
                resolve_schema_include_contained(
                    canonical_dir.as_deref(),
                    schema_dir,
                    loc,
                    max_schema_bytes,
                )
            },
            root_name.as_deref(),
        ) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("Schema compilation failed: {:?}", e);
                return ExitCode::FAILURE;
            }
        }
    } else {
        println!("[1/4] Using built-in NATO STANAG 5602 SIMPLE schema...");
        // Compile the embedded STANAG 5602 schema; default root is `SimplePacket` (or e.g. `SimpleTerminalStatus`).
        match compile_simple_schema(root_name.as_deref().or(Some("SimplePacket"))) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("Built-in schema compilation failed: {:?}", e);
                return ExitCode::FAILURE;
            }
        }
    };

    // 2. Initialize generator with limits
    // Construct builder limits, then clear `None` entries when the user omitted size caps
    // so `GenerationLimits` distinguishes unconstrained (`None`) from explicit `usize::MAX`.
    let mut limits = GenerationLimits::new()
        .max_total_size(max_total_size.unwrap_or(usize::MAX))
        .max_payload_size(max_payload_size.unwrap_or(usize::MAX));
    if max_total_size.is_none() {
        limits.max_total_size = None;
    }
    if max_payload_size.is_none() {
        limits.max_payload_size = None;
    }
    // Enforce `max_messages` in `valid` mode (default 10) or whenever `--count` is specified;
    // anomaly modes leave it `None` by default so the full matrix is emitted without truncation.
    if count_explicitly_set || mode == "valid" {
        limits.max_messages = Some(count);
    }

    // Seed the deterministic PRNG and attach budget constraints to the generator instance.
    let mut generator = PayloadGenerator::new(&compiled_schema, seed).with_limits(limits);
    // Attach STANAG 5602 wire fixup (`stanag5602_wire_fixup`) only for the built-in schema:
    // for frames starting with sync bytes `0x49, 0x36` and len >= 16, it patches the LE total
    // byte length at `[2..4]`, packet word count (`>= 4`) at `[10]`, and trailing 2-byte LE sum.
    // Custom schemas must skip this so arbitrary payloads are never mutated.
    if schema_path.is_none() {
        generator = generator.with_post_processor(stanag5602_wire_fixup);
    }

    // Report static schema analysis metrics discovered from the compiled schema tree.
    println!(
        "[2/4] Schema analysis: discovered {} choice branches, {} enum fields, {} bounded fields",
        generator.analysis().choice_branches.len(),
        generator.analysis().enum_fields.len(),
        generator.analysis().bounded_fields.len()
    );

    // 3. Configure network framing
    // Populate L2/L3 addresses and select either unencapsulated raw link frames or UDP/IPv4.
    let net_cfg = NetworkConfig {
        src_mac,
        dst_mac,
        src_ip,
        dst_ip,
    };
    let transport = match transport_name.as_str() {
        "raw" => TransportProtocol::Raw,
        _ => TransportProtocol::Udp {
            src_port: port,
            dst_port: port,
        },
    };

    // 4. Generate payloads and write PCAP
    // Summarize active mode and budget constraints before opening the output capture file.
    let mut details = Vec::new();
    details.push(format!("mode: '{}'", mode));
    if count_explicitly_set {
        details.push(format!("requested count: {}", count));
    }
    if let Some(b) = max_total_size {
        details.push(format!("max total size: {} bytes", b));
    }
    if let Some(p) = max_payload_size {
        details.push(format!("max payload size: {} bytes", p));
    }
    println!("[3/4] Generating payloads ({})...", details.join(", "));

    // Create/truncate the output PCAP file prior to streaming framed packets.
    let mut file = match File::create(&output_path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("Error creating output file '{}': {}", output_path, e);
            return ExitCode::FAILURE;
        }
    };

    // Dispatch to the selected synthesis pipeline and capture the resulting `GenerationReport`.
    let report_res = match mode.as_str() {
        // Emit `count` schema-valid packets directly into the PCAP stream.
        "valid" => generator.write_valid_pcap(&mut file, count, &net_cfg, &transport),
        // Emit the full valid + syntax + semantic matrix; `0` means emit the matrix once without cycling.
        "exhaustive" => {
            let target_count = if count_explicitly_set { count } else { 0 };
            generator.write_exhaustive_pcap(&mut file, target_count, &net_cfg, &transport)
        }
        // Build targeted physical/framing syntax anomalies and cycle them to `target_count`.
        "syntax" => {
            let mut syntax_payloads = Vec::new();
            // Truncation (premature EOF) by dropping 4 trailing octets.
            if let Ok(p) =
                generator.generate_syntax_anomaly(SyntaxAnomaly::Truncated { cut_bytes: 4 })
            {
                syntax_payloads.push(p);
            }
            // Trailing garbage overflow beyond the schema-defined frame end.
            if let Ok(p) = generator
                .generate_syntax_anomaly(SyntaxAnomaly::TrailingGarbage { garbage_bytes: 8 })
            {
                syntax_payloads.push(p);
            }
            // Anchor declared-length distortion on the detected length field, or fallback to offset 0 / width 2.
            // `estimated_width.max(1)` prevents a zero-width corruption target; `delta: 16` forces
            // the declared byte count to disagree with the actual wire frame length.
            let (offset, width) = if let Some(len) = generator.analysis().find_length_field() {
                (len.estimated_offset, len.estimated_width.max(1))
            } else {
                (0, 2)
            };
            if let Ok(p) =
                generator.generate_syntax_anomaly(SyntaxAnomaly::DeclaredLengthMismatch {
                    field_offset: offset,
                    field_width: width,
                    delta: 16,
                })
            {
                syntax_payloads.push(p);
            }
            // Fractional 3-bit shift to desynchronize byte/bit-aligned field boundaries.
            if let Ok(p) =
                generator.generate_syntax_anomaly(SyntaxAnomaly::BitMisaligned { extra_bits: 3 })
            {
                syntax_payloads.push(p);
            }
            // Synthesize an out-of-domain dispatch key for each `xs:choice` discriminator.
            for (discriminator_name, valid_keys) in
                generator.analysis().find_choice_discriminators()
            {
                // If every valid choice key is ASCII digits, synthesize `max_key + 99` as `UnsignedInt`;
                // otherwise emit a sentinel string guaranteed not to match any schema branch key.
                let invalid_key = if valid_keys
                    .iter()
                    .all(|s| s.chars().all(|c| c.is_ascii_digit()))
                {
                    let max_key = valid_keys
                        .iter()
                        .filter_map(|s| s.parse::<u64>().ok())
                        .max()
                        .unwrap_or(0);
                    dfdl_core::infoset::value::DfdlValue::UnsignedInt(
                        (max_key.saturating_add(99)) as u32,
                    )
                } else {
                    dfdl_core::infoset::value::DfdlValue::String(
                        "__INVALID_DISPATCH_KEY__".to_string(),
                    )
                };
                if let Ok(p) = generator.generate_syntax_anomaly(SyntaxAnomaly::WrongDispatchKey {
                    discriminator_name,
                    invalid_key,
                }) {
                    syntax_payloads.push(p);
                }
            }
            // Passing `0` when `--count` is omitted writes each constructed anomaly once.
            // Convert I/O / PCAP writer errors into `DFDLErrorKind::Unparse` to unify `report_res` type.
            let target_count = if count_explicitly_set { count } else { 0 };
            generator
                .write_cycled_pcap(
                    &mut file,
                    &syntax_payloads,
                    target_count,
                    &net_cfg,
                    &transport,
                )
                .map_err(|e| {
                    dfdl_core::error::DFDLError::new(
                        dfdl_core::error::DFDLErrorKind::Unparse,
                        &e.to_string(),
                    )
                })
        }
        // Derive the exhaustive suite and retain only `SemanticAnomaly` entries (facet/enum/range violations).
        "semantic" => {
            // Generate the full matrix first because semantic anomalies reuse valid schema baseline trees.
            let full_suite = match generator.generate_exhaustive_suite() {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("Failed to generate semantic payloads: {:?}", e);
                    return ExitCode::FAILURE;
                }
            };
            // Filter out valid and syntax payloads so only semantic constraint violations remain.
            let semantic_payloads: Vec<_> = full_suite
                .into_iter()
                .filter(|p| {
                    matches!(
                        p.mode,
                        dfdl_payload_generator::PayloadMode::SemanticAnomaly(_)
                    )
                })
                .collect();
            // Passing `0` when `--count` is omitted writes each semantic anomaly once.
            // Convert I/O / PCAP writer errors into `DFDLErrorKind::Unparse` to unify `report_res` type.
            let target_count = if count_explicitly_set { count } else { 0 };
            generator
                .write_cycled_pcap(
                    &mut file,
                    &semantic_payloads,
                    target_count,
                    &net_cfg,
                    &transport,
                )
                .map_err(|e| {
                    dfdl_core::error::DFDLError::new(
                        dfdl_core::error::DFDLErrorKind::Unparse,
                        &e.to_string(),
                    )
                })
        }
        // Reject unsupported generation modes explicitly.
        unknown => {
            eprintln!(
                "Unknown mode '{}'. Supported modes: valid, exhaustive, syntax, semantic",
                unknown
            );
            return ExitCode::FAILURE;
        }
    };

    // Unwrap the PCAP generation report or abort with diagnostic on unparse/I/O error.
    let report = match report_res {
        Ok(r) => r,
        Err(e) => {
            eprintln!("Failed writing PCAP capture: {:?}", e);
            return ExitCode::FAILURE;
        }
    };

    // Print structured summary metrics for the completed capture.
    // Displays packet count, optional message limit, total PCAP byte footprint (including
    // PCAP global/packet headers and L2/L3/L4 encapsulation), and stop-condition flags.
    println!("[4/4] Output PCAP capture written to '{}'", output_path);
    println!("------------------------------------------------------------------");
    println!(" Generation Report Summary:");
    println!("   - Packets written:         {}", report.message_count);
    // Only show target message limit when `valid` mode or `--count` constrained `max_messages`.
    if let Some(limit_msg) = limits.max_messages {
        println!("   - Target message limit:    {}", limit_msg);
    }
    // Distinguish budgeted runs (`--max-size` given) from unbudgeted total-byte runs.
    if let Some(budget) = max_total_size {
        println!(
            "   - Total capture size:      {} bytes (budget: {} bytes)",
            report.total_bytes, budget
        );
    } else {
        println!("   - Total capture size:      {} bytes", report.total_bytes);
    }
    // Report per-payload truncation cap when `--max-payload-size` was requested.
    if let Some(p) = max_payload_size {
        println!("   - Max payload size:        {} bytes", p);
    }
    // Surface exact termination reasons for automated CI/test harness inspection.
    println!(
        "   - Reached message limit:   {}",
        report.reached_message_limit
    );
    println!(
        "   - Reached size limit:      {}",
        report.reached_size_limit
    );
    println!("------------------------------------------------------------------");

    // Provide actionable stderr/stdout guidance explaining why generation stopped.
    if report.message_count == 0 && report.reached_size_limit {
        // Warn when `--max-size` was too small to fit even the 24-byte global header + first packet.
        let budget = max_total_size.unwrap_or(0);
        eprintln!(
            "[!] NOTE: 0 packets were written because the requested --max-size ({} bytes)",
            budget
        );
        eprintln!("    is smaller than the minimum packet size for this schema.");
        eprintln!("    To generate packets within this budget, either:");
        eprintln!(
            "      1) Increase total capture size: --max-size <BYTES> (e.g. --max-size 100000)"
        );
        eprintln!(
            "      2) Or limit individual payload size: --max-payload-size 500 --max-size {}",
            budget
        );
    } else if report.reached_size_limit {
        // Generation stopped cleanly after hitting the byte budget (partial packet stream emitted).
        if let Some(budget) = max_total_size {
            println!("[i] Info: Stopped generation upon reaching --max-size budget ({} bytes written, budget: {} bytes).", report.total_bytes, budget);
        } else {
            println!(
                "[i] Info: Stopped generation upon reaching size limit ({} bytes written).",
                report.total_bytes
            );
        }
    } else if report.reached_message_limit {
        // Generation completed the full requested packet count without hitting any size ceiling.
        println!(
            "[i] Info: Successfully reached requested message count ({} packets).",
            report.message_count
        );
    }

    println!("Capture is ready for inspection with Wireshark and DFDL dissectors.");

    ExitCode::SUCCESS
}

/// Unit tests for CLI helper utilities in `dfdl-pcap-gen`.
#[cfg(test)]
mod tests {
    use super::parse_byte_size;

    /// Verifies `parse_byte_size` handling of plain integers, fractional binary units,
    /// negative quantities, non-finite floats (`NaN`/`inf`), and `usize` overflow inputs.
    ///
    /// # Arguments
    ///
    /// None (standard Cargo unit test).
    ///
    /// # Returns
    ///
    /// Returns `()` and panics if any assertion fails.
    #[test]
    fn test_parse_byte_size_edge_cases() {
        // Unitless decimal integer should parse verbatim as bytes.
        assert_eq!(parse_byte_size("512"), Some(512));
        // Fractional kilobytes scale by binary 1024 (1.5 * 1024 = 1536).
        assert_eq!(parse_byte_size("1.5kb"), Some(1536));
        // Negative sizes must be rejected rather than truncated to 0.
        assert_eq!(parse_byte_size("-5kb"), None);
        // Non-finite IEEE 754 float strings (`NaN`, `inf`) must be rejected.
        assert_eq!(parse_byte_size("NaNkb"), None);
        assert_eq!(parse_byte_size("infmb"), None);
        // Astronomical values exceeding `usize::MAX` after scaling must fail cleanly.
        assert_eq!(parse_byte_size("9999999999999999999gb"), None);
    }

    /// `AUD-H20`: Verifies `read_schema_file_bounded` and `resolve_schema_include_contained`
    /// reject oversized files, parent traversal (`..`), and absolute paths.
    #[test]
    fn test_aud_h20_bounded_and_contained_schema_reads() {
        let dir = std::env::temp_dir().join(format!("dfdl_pcap_gen_h20_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap_or_default();
        let schema_path = dir.join("tiny.xsd");
        std::fs::write(&schema_path, b"0123456789").unwrap_or_default();

        assert!(super::read_schema_file_bounded(&schema_path, 16).is_ok());
        assert!(super::read_schema_file_bounded(&schema_path, 4).is_err());

        let canon = std::fs::canonicalize(&dir).ok();
        assert!(super::resolve_schema_include_contained(
            canon.as_deref(),
            &dir,
            "../etc/passwd",
            64
        )
        .is_none());
        assert!(
            super::resolve_schema_include_contained(canon.as_deref(), &dir, "/etc/passwd", 64)
                .is_none()
        );
        assert!(
            super::resolve_schema_include_contained(canon.as_deref(), &dir, "tiny.xsd", 4)
                .is_none()
        );
        assert!(
            super::resolve_schema_include_contained(canon.as_deref(), &dir, "tiny.xsd", 64)
                .is_some()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
