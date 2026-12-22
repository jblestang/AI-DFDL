# dfdl-fallback-conformance

TDML conformance suite verifying that missing or invalid DFDL properties, entities, length functions, and paths raise explicit errors instead of silently falling back to defaults.

## Overview & Architecture Role

- **Workspace layer:** Layer 6 — host `std` conformance crate (see [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md)).
- **Environment:** Host `std` (test-only crate driven by `dfdl-tests`).
- **Responsibilities:** Executes six TDML suites under `tdml/` via `tests/run_tdml.rs` to catch silent property defaults and fallback regressions in `dfdl-core` and `dfdl-schema`.

## Included TDML Suites (`tdml/`)

- **Strict missing-property mode (`TdmlRunner::run_suite_strict`):**
  - `01_no_property_defaults.tdml`
  - `05_required_properties_matrix.tdml`
  - `06_required_properties_to_verify.tdml`
- **Standard mode (`TdmlRunner::run_suite`):**
  - `02_invalid_entities.tdml`
  - `03_length_functions.tdml`
  - `04_paths.tdml`

## Features & Dependencies

- **Features:** none defined in `Cargo.toml`.
- **Dependencies:** `dfdl-tests` (`[dev-dependencies]` only).

## Usage / Commands

```bash
cargo test -p dfdl-fallback-conformance
```

## License

Dual-licensed under Apache License 2.0 ([`../../LICENSE-APACHE`](../../LICENSE-APACHE)) or MIT ([`../../LICENSE-MIT`](../../LICENSE-MIT)). See [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md) for the workspace architecture.
