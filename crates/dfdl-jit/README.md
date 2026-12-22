# dfdl-jit

Cranelift-based native x86_64/aarch64 JIT decoder and encoder for eligible fixed-layout DFDL 1.0 binary schemas.

## Overview & Architecture Role

- **Workspace layer:** Layer 6 — host `std` crate (see [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md)).
- **Environment:** Host `std` (requires executable JIT memory via Cranelift; not `#![no_std]`).
- **Responsibilities:** Lowers statically sized DFDL 1.0 binary schemas—scalars, sub-byte MSB-first bitfields, fixed-count arrays, and 1-byte-discriminated choices—into native `extern "C"` machine-code codecs with zero steady-state heap allocation. Unsupported constructs fail closed with `JitError::UnsupportedSchema` or fall back to interpreter execution via `HybridRuntime`.
- **Key invariants:**
  - Enforces a 16 MiB cap (`layout::MAX_JIT_RECORD_BYTES`) on record and minimum wire sizes so Cranelift offsets fit safely in signed 32-bit displacements.
  - Emits `extern "C"` codecs returning consumed/written byte count (`>= 0`), `-1` (`BufferTooShort`), `-2` (`DestinationTooSmall`), or `<= -1000` (unmatched choice discriminant encoded as `-1000 - tag`).

## Key Modules & APIs

- `layout`: `JitRecordLayout`, `JitFieldMeta`, `JitArrayMeta`, and `JitBranchLayout`.
- `optimizer`: `JitOptimizer`, `JitOptimizationLevel` (`Standard` / `Aggressive` bitfield register fusion), `OptimizedPlan`, and `OptimizedOp`.
- `compiler`: native `JitDecoder` and `JitEncoder` compilation and execution handles.
- `hybrid`: `HybridRuntime`, `JitEligibility`, and `SubtreeEligibility` combining JIT subtrees with `ParserEngine`/`UnparserEngine` fallback.
- `error`: `JitError` and `JitResult`.

## Features & Dependencies

- **Features:** none defined in `Cargo.toml`.
- **Dependencies:** `dfdl-core`, `dfdl-sir`, `dfdl-parser`, `dfdl-unparser` (with `std`), plus `cranelift`, `cranelift-jit`, `cranelift-module`, `cranelift-frontend`, and `cranelift-native` (`0.137.0`).

## Usage / Commands

```bash
cargo check -p dfdl-jit
cargo test -p dfdl-jit
```

## License

Dual-licensed under Apache License 2.0 ([`../../LICENSE-APACHE`](../../LICENSE-APACHE)) or MIT ([`../../LICENSE-MIT`](../../LICENSE-MIT)). See [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md) for the workspace architecture.
