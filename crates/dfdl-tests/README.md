# dfdl-tests

TDML test runner, integration test suite, official Apache Daffodil conformance tests, and differential backend parity harness.

## Overview & Architecture Role

- **Workspace layer:** Layer 6 — host `std` verification crate (see [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md)).
- **Environment:** Host `std` (library exporting `tdml` + integration tests under `tests/`).
- **Responsibilities:** Parses and executes TDML (Test Data Markup Language) suites, validates XML infosets and diagnostic outputs, and runs cross-backend differential parity and deterministic fuzz-smoke tests across the DFDL engine.

## Key Modules & Suites

- `src/tdml`: TDML XML parser and runner (`TdmlTestSuite`, `TdmlRunner`), assembling text, hex/byte, bit-oriented, and external payloads for parser/unparser test cases.
- `src/tests`:
  - `tdml_core` & `tdml_features`: official Apache Daffodil TDML suite and feature tests.
  - `dfdl_schemas`: real-world DFDLSchemas tests (including JPEG).
  - `ogf_dfdl10_conformance`, `conformance_clusters`, `sections_a_to_r`: OGF DFDL 1.0 conformance coverage.
- `tests/`: integration and differential parity targets including `differential_backend_parity`, `fast_path_differential_parity`, `escape_scheme_conformance`, `fuzz_smoke`, `kernel_roundtrip`, `semantic_engine_integration`, and targeted parser/unparser suites.
- [`UPSTREAM_TDML_DEFECTS.md`](UPSTREAM_TDML_DEFECTS.md): documented defects in upstream TDML test cases.

## Features & Dependencies

- **Features:** none defined in `Cargo.toml`.
- **Dependencies:** `dfdl-core`, `dfdl-sir`, `dfdl-expression`, `dfdl-parser`, `dfdl-unparser`, `dfdl-layers` (with `std`, `test-layers`), `dfdl-schema`, and `dfdl-xml` (plus `dfdl-hir`, `dfdl-jit`, `dfdl-kernel`, `dfdl-regex`, and `dfdl-validator` in `[dev-dependencies]`).

## Usage / Commands

```bash
cargo test -p dfdl-tests -- --skip test_apache_daffodil_official_tdml_suite --skip test_dfdlschema_jpeg
cargo test --release -p dfdl-tests --lib tests::dfdl_schemas::test_dfdlschema_jpeg -- --exact
cargo test --release -p dfdl-tests --lib tests::tdml_core::test_apache_daffodil_official_tdml_suite -- --exact
cargo test -p dfdl-tests --test differential_backend_parity
```

## License

Dual-licensed under Apache License 2.0 ([`../../LICENSE-APACHE`](../../LICENSE-APACHE)) or MIT ([`../../LICENSE-MIT`](../../LICENSE-MIT)). See [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md) for the workspace architecture.
