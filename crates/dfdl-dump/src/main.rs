//! Command-line binary that compiles a DFDL schema, parses a `.bin` file,
//! and writes the resulting XML Infoset to standard output.
//!
//! # Architecture Role
//! Acts as the thin process entry point over the `dfdl_dump` library crate,
//! isolating OS-facing concerns (`std::env::args`, standard output/error
//! streams, and process exit codes) from the library's panic-free parsing and
//! serialization pipeline.
//!
//! # Key Invariants
//! - Skips `argv[0]` (the executable name) before passing arguments to
//!   `parse_cli_args`.
//! - Writes `HELP_TEXT` or the UTF-8 XML Infoset verbatim to `stdout` via
//!   `print!` so no extra trailing newline is injected after the document.
//! - Directs all CLI, file I/O, schema compilation, and DFDL parse errors to
//!   `stderr` with an `"Error: "` prefix and exits with `ExitCode::FAILURE`.
//!
//! # Normative References
//! - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (DFDL Infoset)
//! - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parsing overview and failure handling)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden groups excluded from public Infoset)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)

#![deny(missing_docs)]

use std::env;
use std::process::ExitCode;

use dfdl_dump::{dump_files_to_xml, parse_cli_args, CliAction, HELP_TEXT};

/// Executes the `dfdl-dump` CLI pipeline and maps the outcome to an `ExitCode`.
///
/// Parses command-line flags and positional arguments via `parse_cli_args`,
/// either printing the usage banner (`CliAction::ShowHelp`) or compiling the
/// DFDL schema, parsing the binary payload, and emitting the XML Infoset
/// (`CliAction::Run`). Returning `ExitCode` instead of calling
/// `std::process::exit` ensures normal stack unwinding and stream flushing.
///
/// # Returns
/// - `ExitCode::SUCCESS` when help is displayed or XML Infoset output succeeds.
/// - `ExitCode::FAILURE` when argument validation, file I/O, schema
///   compilation, external variable binding, or binary parsing fails.
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103)
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
fn main() -> ExitCode {
    // Skip `argv[0]` (the program path) since `parse_cli_args` expects only flags and operands.
    match parse_cli_args(env::args().skip(1)) {
        Ok(CliAction::ShowHelp) => {
            // `HELP_TEXT` already ends with a newline; emit it verbatim to stdout.
            print!("{HELP_TEXT}");
            ExitCode::SUCCESS
        }
        // Compile the DFDL schema, parse the binary payload, and serialize the Infoset to XML.
        Ok(CliAction::Run(config)) => match dump_files_to_xml(&config) {
            Ok(xml) => {
                // Emit the serialized UTF-8 XML document (declaration + root element) to stdout.
                print!("{xml}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                // Surface file I/O, schema compilation, variable binding, or parse errors on stderr.
                eprintln!("Error: {err}");
                ExitCode::FAILURE
            }
        },
        Err(err) => {
            // Report unknown flags, duplicate options, or missing required file paths on stderr.
            eprintln!("Error: {err}");
            ExitCode::FAILURE
        }
    }
}

