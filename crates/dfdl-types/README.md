# dfdl-types

Shared `#![no_std]` foundation types, diagnostics, resource limits, offsets, and panic-free utilities.

## Overview & Architecture Role

- **Workspace layer:** Layer 1 — shared foundation (see [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md)).
- **Environment:** `#![no_std]` + `alloc` by default, `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`.
- **Responsibilities:** Defines the zero-overhead vocabulary layer shared by `dfdl-io`, `dfdl-infoset`, `dfdl-core`, `dfdl-hir`, `dfdl-expression`, and all runtime backends without pulling in schema IR, expression parsing, or execution engines.
- **Key invariants:**
  - Strict checked arithmetic and panic-free utility helpers aligned with workspace Clippy lints.
  - Centralizes `ResourceLimits` bounds reused across schema compilation, I/O, and runtime execution.

## Key Modules & APIs

- `error`: `DFDLError`, `DFDLErrorKind`, `DFDLErrorSubtype`, `DFDLResult`, and `ErrorMessage`.
- `limits`: `ResourceLimits` and `DEFAULT_MAX_SKIP_LENGTH_IN_BYTES`.
- `types`: shared primitives including `QName`, `Namespace`, `SourceLocation`, `BitOffset`, `ByteOffset`, `SymbolId`, `UnqualifiedPathStepPolicy`, and `BinaryNumberCheckPolicy`.
- `util`: pure panic-free numeric, decimal, and collection utility helpers.

## Features & Dependencies

- **Features:** `default = []`, `std = ["dfdl-xml/std"]`.
- **Dependencies:** `dfdl-xml` (only workspace dependency; zero external dependencies).

## Usage / Commands

```bash
cargo check --no-default-features -p dfdl-types
cargo test -p dfdl-types
```

## License

Dual-licensed under Apache License 2.0 ([`../../LICENSE-APACHE`](../../LICENSE-APACHE)) or MIT ([`../../LICENSE-MIT`](../../LICENSE-MIT)). See [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md) for the workspace architecture.
