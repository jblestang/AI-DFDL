# dfdl-schema

XSD 1.0 and DFDL 1.0 schema compiler producing HIR (`CompiledSchema`) and Semantic IR (`SemanticSchema`) (`#![no_std]` + `alloc`).

## Overview & Architecture Role

- **Workspace layer:** Layer 5 — schema compiler (see [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md)).
- **Environment:** `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`.
- **Responsibilities:** Parses XML Schema 1.0 documents with DFDL 1.0 annotations via `dfdl-xml`, resolves `<xs:include>`/`<xs:import>` graphs safely, applies `dfdl:ref` format inheritance and property scoping through `dfdl-hir`, validates expressions via `dfdl-expression`, and outputs `CompiledSchema` / `SemanticSchema` IR.
- **Key invariants:**
  - Zero runtime engine dependencies (`dfdl-layers`, `dfdl-parser`, `dfdl-unparser`, `dfdl-validator` are `[dev-dependencies]` only).
  - Cycle-safe include/import resolution tracks visited `(kind, namespace, location)` keys.
  - Panic-free and `std::fs`-free; callers plug in their own `SchemaResolver` for multi-file schemas.

## Key Modules & APIs

- `compiler`: `SchemaCompiler`, `MissingPropertyPolicy`, and `InvalidRestrictionPolicy`.
- `resolver`: `SchemaResolver` trait, `NullResolver`, `MapResolver`, `CachingResolver`, and built-in Daffodil formats.
- `annotation`: extraction of `dfdl:*`, `dfdlx:*`, and `daf:*` attributes and `<dfdl:property>` elements.
- `xsd_ast`: `XsdSchema`, `XsdArena`, `XsdElement`, `XsdSequence`, `XsdTerm`, `XsdType`, and `TermId`.

## Features & Dependencies

- **Features:** `default = []`, `std`.
- **Dependencies:** `dfdl-core`, `dfdl-expression`, `dfdl-hir`, `dfdl-sir`, and `dfdl-xml` (all with `default-features = false`; zero external dependencies).

## Usage / Commands

```bash
cargo check --no-default-features -p dfdl-schema
cargo test -p dfdl-schema
```

## License

Dual-licensed under Apache License 2.0 ([`../../LICENSE-APACHE`](../../LICENSE-APACHE)) or MIT ([`../../LICENSE-MIT`](../../LICENSE-MIT)). See [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md) for the workspace architecture.
