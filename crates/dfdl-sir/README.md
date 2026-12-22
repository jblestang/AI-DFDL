# dfdl-sir

Compiled DFDL 1.0 Semantic Intermediate Representation (SIR), plan pools, capability analysis, and arena eligibility (`#![no_std]` + `alloc`).

## Overview & Architecture Role

- **Workspace layer:** Layer 3b — compiled Semantic IR (see [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md)).
- **Environment:** `#![no_std]` + `alloc` by default, `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`.
- **Responsibilities:** Defines the pure compiled IR consumed directly by all runtime backends (`dfdl-parser`, `dfdl-unparser`, `dfdl-validator`, `dfdl-jit`, and `dfdl-payload-generator`), keeping backend crates independent from `dfdl-hir` and from runtime `icu_*`/`jiff` formatters.
- **Boundary invariant:** Zero dependency on `dfdl-kernel`, `icu_*`, or `jiff`.

## Key Modules & APIs

- `semantic`: lowered SIR plans and analyses including `SemanticSchema`, `SemanticTerm`, `TermAnalysis`, `PhysicalCodecPlan`, `capability`, `arena_eligibility`, `path_match`, `framing`, `format`, `choice`, `sequence`, `expr_plan`, `validation`, `calendar`, `group_ref`, and `property_lookup`.
- `common`: neutral value types, delimiter tables, escape schemes, facets, pre-compiled ICU patterns, and property parsers shared between HIR and SIR (e.g., `parse_binary_float_rep`, `validate_binary_calendar_pattern`).
- `types`: structural enums and descriptors (`NodeId`, `LengthKind`, `AlignmentKind`, `Representation`, `EmptyElementParsePolicy`, `DfdlProp`, `DfdlPropExpr`).

## Features & Dependencies

- **Features:** `default = []`, `std`, `test-helpers = ["std", "dfdl-core/test-helpers"]`.
- **Dependencies:** `dfdl-core`, `dfdl-infoset`, `dfdl-io`, `dfdl-types`, `pest`, `pest_derive` (all with `default-features = false`).

## Usage / Commands

```bash
cargo check --no-default-features -p dfdl-sir
cargo test -p dfdl-sir
```

## License

Dual-licensed under Apache License 2.0 ([`../../LICENSE-APACHE`](../../LICENSE-APACHE)) or MIT ([`../../LICENSE-MIT`](../../LICENSE-MIT)). See [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md) for the workspace architecture.
