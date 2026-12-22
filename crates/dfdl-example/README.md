# dfdl-example

Reference DFDL schemas, decoding pipelines, PCAP validation, and runnable examples for aviation and tactical data link protocols.

## Overview & Architecture Role

- **Workspace layer:** Layer 6 — host `std` examples crate (see [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md)).
- **Environment:** Host `std` (library + runnable examples under `examples/`).
- **Responsibilities:** Demonstrates end-to-end schema compilation (`SchemaCompiler`), binary/text parsing (`ParserEngine` over MSB-first big-endian `BitReader`), validation, PCAP capture reading, and XML 1.0 infoset serialization across operational standards:
  - Eurocontrol ASTERIX Categories `001`, `002`, `034`, and `048`
  - NATO STANAG 5602 (SIMPLE) packet framing and Control & Management messages
  - Link 16 / STANAG 5516 (TADIL J) J-Series tactical messages
  - EUROCONTROL ADEXP (Air Traffic Services Data Exchange Presentation) messages

## Key Modules & Examples

- `src/lib.rs`: embedded reference schemas, parsing helpers (`parse_asterix_record`, `parse_simple_packet`), and `infoset_to_xml`.
- `src/adexp.rs`: EUROCONTROL ADEXP message parsing pipeline (`parse_adexp_message`).
- `src/pcap.rs`: PCAP reading and packet validation helpers.
- Runnable examples (`examples/`):
  - `validate_pcap`: validates packets from a PCAP capture.
  - `dump_xml`: parses a protocol sample and prints the XML infoset.
  - `stanag5602_simple`: NATO STANAG 5602 (SIMPLE) decoding example.
  - `adexp_parse`: EUROCONTROL ADEXP text-message parsing example.

## Features & Dependencies

- **Features:** none defined in `Cargo.toml`.
- **Dependencies:** `dfdl-core`, `dfdl-sir`, `dfdl-parser` (with `std`), and `dfdl-schema` (`dfdl-benchmark` in `[dev-dependencies]`).

## Usage / Commands

```bash
cargo check -p dfdl-example --all-targets
cargo test -p dfdl-example
cargo run -p dfdl-example --example validate_pcap
cargo run -p dfdl-example --example dump_xml
cargo run -p dfdl-example --example stanag5602_simple
cargo run -p dfdl-example --example adexp_parse
```

## License

Dual-licensed under Apache License 2.0 ([`../../LICENSE-APACHE`](../../LICENSE-APACHE)) or MIT ([`../../LICENSE-MIT`](../../LICENSE-MIT)). See [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md) for the workspace architecture.
