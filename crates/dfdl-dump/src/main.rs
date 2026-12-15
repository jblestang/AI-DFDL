//! Command-line binary that compiles a DFDL schema, parses a `.bin` file,
//! and writes the resulting XML Infoset to standard output.
//!
//! Standard reference: [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103), [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/).

#![deny(missing_docs)]

use std::env;
use std::process::ExitCode;

use dfdl_dump::{dump_files_to_xml, parse_cli_args, CliAction, HELP_TEXT};

fn main() -> ExitCode {
    match parse_cli_args(env::args().skip(1)) {
        Ok(CliAction::ShowHelp) => {
            print!("{HELP_TEXT}");
            ExitCode::SUCCESS
        }
        Ok(CliAction::Run(config)) => match dump_files_to_xml(&config) {
            Ok(xml) => {
                print!("{xml}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("Error: {err}");
                ExitCode::FAILURE
            }
        },
        Err(err) => {
            eprintln!("Error: {err}");
            ExitCode::FAILURE
        }
    }
}

