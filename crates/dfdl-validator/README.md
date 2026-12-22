# dfdl-validator

Portable zero-allocation fixed-binary DFDL streaming validator engine (`#![no_std]` + `alloc`).

## Overview & Architecture Role

- **Workspace layer:** Layer 4 — portable streaming validator (see [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md)).
- **Environment:** `#![no_std]` + `alloc` by default, `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`.
- **Responsibilities:** Compiles a `CapabilityReport`-checked `ValidatorPlan` from `dfdl_sir::SemanticSchema` metadata and validates fixed-binary `&[u8]` payloads (structure, `dfdlx:repType`, choice dispatch, and XSD constraining facets) without allocating an infoset tree.
- **Key invariants:**
  - Zero steady-state heap allocation on healthy paths after `PortableValidator::new` preallocates slot and diagnostic storage.
  - Separates fatal framing, truncation, choice-dispatch, `dfdlx:repValues`, boolean representation, and `US-ASCII` failures (`ProcessingFailure`) from configurable non-fatal XSD facet mismatches (`ValidationIssue`).
  - Uses overflow-checked bit arithmetic for all cursor steps and spans.
  - Depends solely on `dfdl-core` and `dfdl-sir` (zero `dfdl-kernel`, `icu_*`, or `jiff` dependencies).

## Key Modules & APIs

- `plan`: compiles `SemanticSchema` into a flat, branch-structured `ValidatorPlan` with static bit offsets, `ValueSlotId` bindings for `choiceDispatchKey`, and bit-skipping coalescing.
- `engine`: executes `ValidatorPlan` via `PortableValidator`, configured with `ValidatorConfig`, returning `ValidationOutcome`, `ProcessingFailure`, and bounded `dfdl_sir::semantic::ValidationIssue` diagnostics.

## Features & Dependencies

- **Features:** `default = []`, `std = ["dfdl-core/std", "dfdl-sir/std"]`.
- **Dependencies:** `dfdl-core` and `dfdl-sir` (both with `default-features = false`; `dfdl-hir` and `dfdl-parser` are `[dev-dependencies]` only).

## Usage / Commands

```bash
cargo check --no-default-features -p dfdl-validator
cargo test -p dfdl-validator
```

## License

Dual-licensed under Apache License 2.0 ([`../../LICENSE-APACHE`](../../LICENSE-APACHE)) or MIT ([`../../LICENSE-MIT`](../../LICENSE-MIT)). See [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md) for the workspace architecture.
