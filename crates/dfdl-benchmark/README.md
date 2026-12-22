# dfdl-benchmark

Benchmarking, differential parity, and qualification harness using embedded FakeTDL tactical messaging assets.

## Overview & Architecture Role

- **Workspace layer:** Layer 6 — host `std` benchmarking crate (see [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md)).
- **Environment:** Host `std` (binary `dfdl-benchmark` + library).
- **Responsibilities:** Compiles embedded multi-file FakeTDL schemas (64-byte MSB-first big-endian messages), validates binary roundtrip identity and reference XML infosets, and measures p50/p99/mean latency, throughput, and heap allocations across four execution tiers:
  1. General interpreted `ParserEngine` / `UnparserEngine` (`InfosetDocument`).
  2. Reusable flat `InfosetArena` fast paths (`parse_into_arena` / `unparse_arena`).
  3. Zero-infoset-tree `PortableValidator` (`dfdl-validator`).
  4. Hand-written native Rust baselines (`native`).

## Key Modules & APIs

- `src/lib.rs`: embedded FakeTDL `schemas` and `data`, `resolve_faketdl_schema`, `compile_faketdl_schema`, `parse_faketdl`, `unparse_faketdl`, `validate_infoset`, `benchmark_op`, `benchmark_fallible_op`, and table formatting helpers.
- `src/native.rs`: hand-written zero-interpretation FakeTDL encoder/decoder baseline.
- `src/workloads.rs`: Gate Q / Gate E qualification suite (`--qualify`) profiling memory footprints and W1–W6 multi-workload throughput/allocation telemetry with `CountingAlloc`.
- `src/main.rs`: CLI runner supporting default FakeTDL mode and `--qualify` mode, configurable via `BENCH_ITERS`.

## Features & Dependencies

- **Features:** none defined in `Cargo.toml`.
- **Dependencies:** `dfdl-core`, `dfdl-sir`, `dfdl-hir`, `dfdl-parser`, `dfdl-unparser`, `dfdl-validator` (with `std`), `dfdl-schema`, and `dfdl-xml`.

## Usage / Commands

```bash
cargo run --release -p dfdl-benchmark
cargo run --release -p dfdl-benchmark -- --qualify
BENCH_ITERS=20000 cargo run --release -p dfdl-benchmark
cargo test -p dfdl-benchmark
```

## License

Dual-licensed under Apache License 2.0 ([`../../LICENSE-APACHE`](../../LICENSE-APACHE)) or MIT ([`../../LICENSE-MIT`](../../LICENSE-MIT)). See [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md) for the workspace architecture.
