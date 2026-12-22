# dfdl-hir

Compile-time High-Level Schema IR (HIR), property scoping/resolution, `SchemaBuilder`, and HIR-to-SIR lowering (`#![no_std]` + `alloc`).

## Overview & Architecture Role

- **Workspace layer:** Layer 4 — compile-time HIR (see [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md)).
- **Environment:** `#![no_std]` + `alloc` by default, `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`.
- **Responsibilities:** Represents the compile-time schema graph (`CompiledSchema`, `CompiledTerm`, `ResolvedProperties`), resolves DFDL property scoping and inheritance, validates paths and expressions (calling `dfdl-expression` directly for constant folding and UDF resolution), and lowers HIR into immutable `dfdl_sir::semantic::SemanticSchema` plans.
- **Boundary invariant:** Runtime engines (`dfdl-parser`, `dfdl-unparser`, `dfdl-validator`, `dfdl-jit`) operate solely on lowered SIR from `dfdl-sir` and have zero normal dependency on `dfdl-hir`.

## Key Modules & APIs

- `ir`: `CompiledSchema`, `CompiledTerm`, `ResolvedProperties`, and structural/SIR validation checks (`ir::validation`).
- `properties`: `PropertyStore`, `PropertyScope`, `PropertyMeta`, and `PropertyMergePolicy`.
- `builder`: `SchemaBuilder` for constructing compile-time schema graphs.
- `lowering`: `SemanticLowerer` converting HIR into `dfdl_sir::SemanticSchema`.
- Re-exports `DfdlProp` and `DfdlPropExpr` from `dfdl-sir`.

## Features & Dependencies

- **Features:** `default = []`, `std`, `test-helpers = ["std", "dfdl-core/test-helpers", "dfdl-sir/test-helpers"]`.
- **Dependencies:** `dfdl-core`, `dfdl-expression`, `dfdl-infoset`, `dfdl-io`, `dfdl-sir`, `dfdl-types` (all with `default-features = false`; zero external dependencies).

## Usage / Commands

```bash
cargo check --no-default-features -p dfdl-hir
cargo test -p dfdl-hir
```

## License

Dual-licensed under Apache License 2.0 ([`../../LICENSE-APACHE`](../../LICENSE-APACHE)) or MIT ([`../../LICENSE-MIT`](../../LICENSE-MIT)). See [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md) for the workspace architecture.
