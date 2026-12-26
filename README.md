# AI-DFDL

A `#![no_std]` + `alloc` Rust implementation of the [OGF DFDL 1.0 (GFD-R-P.240)](https://www.ogf.org/documents/GFD.240.pdf) specification, with optional host-side Cranelift JIT code generation, a portable binary validator, and a CLI inspector.

## Workspace Layout (23 Crates)

### Core Crates (16 `#![no_std]` + `alloc`)

| Crate | Purpose |
|---|---|
| `dfdl-types` | Shared IDs, QNames, error types, and core primitives |
| `dfdl-io` | Bitstream reader/writer, alignment, byte/bit order, IBM 390 hex codec |
| `dfdl-encodings` | Character encoding/decoding (ASCII, UTF-8, UTF-16, UTF-32, ISO-8859, EBCDIC, sub-byte) |
| `dfdl-xml` | Bounded streaming XML 1.0 reader with namespace resolution |
| `dfdl-regex` | Bounded backtracking regex compiler and VM (`no_std`) |
| `dfdl-infoset` | Tree and zero-allocation arena infoset representations + XML PUA escaping |
| `dfdl-core` | Expression AST, regex wrapper, and shared limits/utilities |
| `dfdl-layers` | DFDL layer transforms (`base64_MIME`, `gzip`, `boundaryMark`, `checkDigit`, etc.) |
| `dfdl-sir` | Semantic intermediate representation, capability analysis, and arena eligibility |
| `dfdl-kernel` | Shared numeric, calendar, timezone, delimiter, and binary scalar helpers |
| `dfdl-expression` | XPath 2.0 / DFDL expression evaluator |
| `dfdl-schema` | XSD/DFDL schema parser, include/import resolver, and strict validation |
| `dfdl-hir` | High-level intermediate representation and lowering |
| `dfdl-parser` | General DFDL parser plus fixed-binary and direct-arena fast paths |
| `dfdl-unparser` | General DFDL unparser plus direct-arena fast path |
| `dfdl-validator` | Portable zero-allocation binary validator |

### Host / `std` Crates (7 Crates)

| Crate | Purpose |
|---|---|
| `dfdl-jit` | Native x86_64/aarch64 JIT decoder/encoder for eligible fixed binary schemas |
| `dfdl-dump` | CLI tool for compiling a schema and dumping parsed binary input as XML |
| `dfdl-benchmark` | Benchmarking suite and allocator telemetry |
| `dfdl-tests` | Official Apache Daffodil TDML runner, DFDLSchemas tests, and differential parity tests |
| `dfdl-fallback-conformance` | Mandatory property and no-default conformance suite |
| `dfdl-example` | Example host integrations |
| `dfdl-payload-generator` | Synthetic binary payload generator for testing |

*(Nine fuzz targets live under `fuzz/`, excluded from the default workspace; host-only `fuzz_jit` is excluded from the default `scripts/fuzz.sh` core sweep.)*

## Common Commands

```bash
# Formatting and linting
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings

# Verify no_std compilation of all 16 core crates
cargo check --locked --no-default-features \
  -p dfdl-types -p dfdl-io -p dfdl-encodings -p dfdl-xml \
  -p dfdl-regex -p dfdl-infoset -p dfdl-core -p dfdl-sir \
  -p dfdl-kernel -p dfdl-expression -p dfdl-hir -p dfdl-parser \
  -p dfdl-unparser -p dfdl-validator -p dfdl-schema -p dfdl-layers

# Run tests
cargo test --locked --workspace -- --skip test_apache_daffodil_official_tdml_suite --skip test_dfdlschema_jpeg
cargo test --locked --release -p dfdl-tests --lib tests::dfdl_schemas::test_dfdlschema_jpeg -- --exact
cargo test --locked --release -p dfdl-tests --lib tests::tdml_core::test_apache_daffodil_official_tdml_suite -- --exact
cargo test --locked -p dfdl-tests --test differential_backend_parity
cargo test --locked -p dfdl-fallback-conformance

# Supply-chain checks
cargo deny check
cargo vet --locked
cargo audit --deny warnings
cargo audit --deny warnings --file fuzz/Cargo.lock
```

## Documentation

- [ARCHITECTURE.md](ARCHITECTURE.md) — Layered architecture and IR pipeline
- [CONFORMANCE.md](CONFORMANCE.md) — DFDL 1.0 conformance notes
- [SPEC_MAPPING.md](SPEC_MAPPING.md) — Specification-to-code mapping
- [OPERATIONAL_LIMITS.md](OPERATIONAL_LIMITS.md) — Resource bounds and DoS protections
- [PANIC_SAFETY.md](PANIC_SAFETY.md) — First-party panic-safety policy and dependency notes
- [DEPENDENCY_AUDIT.md](DEPENDENCY_AUDIT.md) — Supply-chain audit tracking
- [SECURITY.md](SECURITY.md) — Security reporting and hardening guidance
- [CHANGELOG.md](CHANGELOG.md) — Release and remediation changelog

## License

Dual-licensed under either of:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT License ([LICENSE-MIT](LICENSE-MIT))

at your option.
