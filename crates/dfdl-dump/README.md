# dfdl-dump

Command-line utility and library that compiles a DFDL schema, parses a binary payload, and dumps the XML 1.0 Infoset.

## Overview & Architecture Role

- **Workspace layer:** Layer 6 — host `std` CLI crate (see [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md)).
- **Environment:** Host `std` (binary `dfdl-dump` + testable library).
- **Responsibilities:** Separates CLI parsing, path-contained filesystem schema resolution (`FilesystemResolver`), binary decoding via `ParserEngine`, hidden-group stripping (DFDL 1.0 §14.5), and XML 1.0 Infoset serialization (including `xmlns:xsi` hoisting and PUA remapping) from the thin `src/main.rs` entry point.

## CLI Usage

```bash
cargo run -p dfdl-dump -- <SCHEMA.dfdl.xsd> <INPUT.bin> [--root <ELEMENT>] [-D<VAR>=<VAL>...]
cargo run -p dfdl-dump -- --schema <SCHEMA.dfdl.xsd> --input <INPUT.bin> [--root <ELEMENT>] [-D<VAR>=<VAL>...]
```

| Flag | Description |
| :--- | :--- |
| `-s, --schema <FILE>` | Path to the DFDL XML Schema (`.dfdl.xsd` / `.xsd`) |
| `-i, --input <FILE>` | Path to the binary/raw payload file (`.bin`) |
| `-r, --root <ELEMENT>` | Optional global root element name when schema has multiple roots |
| `-D, -V, --var <VAR>=<VAL>` | Define or override an external DFDL variable value (repeatable) |
| `-l, --allow-leftover` | Allow unconsumed trailing sub-byte zero padding (`< 8` bits of zeros) |
| `-h, --help` | Print help message and exit |

## Key Modules & APIs

- `src/lib.rs`: `CliAction`, `CliConfig`, `HELP_TEXT`, `parse_cli_args`, `compile_schema_file` (backed by internal `FilesystemResolver`), `parse_bytes_to_xml_with_options`, `infoset_to_xml`, and `DumpError`.
- `src/main.rs`: process entry point reading `std::env::args`, writing XML verbatim to `stdout`, and reporting errors to `stderr`.

## Features & Dependencies

- **Features:** none defined in `Cargo.toml`.
- **Dependencies:** `dfdl-core`, `dfdl-sir`, `dfdl-parser`, `dfdl-layers` (with `std`), and `dfdl-schema`.

## Usage / Commands

```bash
cargo check -p dfdl-dump
cargo test -p dfdl-dump
cargo run -p dfdl-dump -- --help
```

## License

Dual-licensed under Apache License 2.0 ([`../../LICENSE-APACHE`](../../LICENSE-APACHE)) or MIT ([`../../LICENSE-MIT`](../../LICENSE-MIT)). See [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md) for the workspace architecture.
