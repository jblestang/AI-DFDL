# dfdl-core

Core DFDL engine vocabulary, expression AST/parser, property entity codecs, and layer/state contracts (`#![no_std]` + `alloc`).

## Overview & Architecture Role

- **Workspace layer:** Layer 3a — core vocabulary (see [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md)).
- **Environment:** `#![no_std]` + `alloc` by default, `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`.
- **Responsibilities:** Unifies the shared foundation crates with DFDL expression parsing/AST metadata, property vocabulary and entity codecs, Section 19 regex wrappers, conformance/spec metadata, and runtime `Layer`/`LayerRegistry`, state, and `ValidationMode` contracts.
- **Boundary invariant:** Holds zero normal or dev dependencies on `dfdl-sir`, `dfdl-kernel`, `dfdl-expression`, `dfdl-hir`, `dfdl-parser`, `dfdl-unparser`, `dfdl-validator`, `dfdl-schema`, `dfdl-layers`, `dfdl-jit`, `icu_*`, or `jiff`.

## Key Modules & APIs

- `expr`: expression AST (`ast`), Pest grammar/parser (`parser`, `dfdl_expression.pest`), path utilities (`path`), variable metadata (`variables`), built-in function signatures (`fn_signatures`), and property vocabulary/entity codecs (`properties`).
- `kernel`: layer contracts (`layer` — `Layer` trait, `LayerRegistry`, global registry hooks), runtime state helpers (`state`), and `ValidationMode`.
- `encoding`, `infoset`, `pattern`: re-exports and wrappers over `dfdl-encodings`, `dfdl-infoset`, and `dfdl-regex`.
- `spec`: `ConformanceLevel`, `FeatureProfile`, `SpecBaseline`, and `DFDL_1_0_BASELINE`.
- `types` & `util`: shared core types and panic-free utilities.
- Re-exports `codec` and `io` from `dfdl-io`, and `error` and `limits` (`ResourceLimits`) from `dfdl-types`.

## Features & Dependencies

- **Features:** `default = []`, `std` (enables `std` on L0–L2 deps), `test-helpers = ["std"]`.
- **Dependencies:** `dfdl-encodings`, `dfdl-infoset`, `dfdl-io`, `dfdl-regex`, `dfdl-types`, `pest`, `pest_derive` (all with `default-features = false`).

## Usage / Commands

```bash
cargo check --no-default-features -p dfdl-core
cargo test -p dfdl-core
```

## License

Dual-licensed under Apache License 2.0 ([`../../LICENSE-APACHE`](../../LICENSE-APACHE)) or MIT ([`../../LICENSE-MIT`](../../LICENSE-MIT)). See [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md) for the workspace architecture.
