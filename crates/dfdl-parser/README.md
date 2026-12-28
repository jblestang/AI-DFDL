# dfdl-parser

Streaming backtracking DFDL 1.0 parser engine with fixed-binary fast paths (`#![no_std]` + `alloc`).

## Overview & Architecture Role

- **Workspace layer:** Layer 4 — runtime parser engine (see [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md)).
- **Environment:** `#![no_std]` + `alloc` by default, `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`.
- **Responsibilities:** Executes compiled `dfdl_sir::SemanticSchema` plans in a single pass over a `BitReader`, producing either an `InfosetDocument` tree (`ParserEngine`) or streaming into a flat `InfosetArena` (`parse_into_arena` / `ArenaSink`).
- **Key invariants:**
  - Operates purely on lowered SIR (`dfdl-hir` is a `[dev-dependencies]` entry only).
  - Lexically scopes dynamic property overrides, delimiters, terminators, hidden-group state, and `dfdl:newVariableInstance` bindings across term boundaries.
  - Permits `dfdl:bitOrder` transitions only on byte boundaries (`alignment_bit_position() % 8 == 0`).
  - Panic-free execution with Point-of-Uncertainty checkpoint/rollback (`pou_stack`) and configurable `ValidationMode`.

## Key Modules & APIs

- `ParserEngine`: general streaming parser supporting framing, alignment, backtracking, variables, assertions/discriminators, delimiters, and DFDL layers.
- `parse_into_arena`: reusable `InfosetArena` entrypoint delegating directly to `ParserEngine`.
- `ValidationMode`: re-exported from `dfdl_core::kernel`.
- Internal modules: `arena`, `binary`, `calendar`, `checkpoint`, `delimiters`, `element`, `groups`, `numbers`, and `text`.

## Features & Dependencies

- **Features:** `default = []`, `std`.
- **Dependencies:** `dfdl-core`, `dfdl-expression`, `dfdl-kernel`, `dfdl-sir`, and `xmlparser` (`0.13`), all with `default-features = false`.

## Usage / Commands

```bash
cargo check --no-default-features -p dfdl-parser
cargo test -p dfdl-parser
```

## License

Dual-licensed under Apache License 2.0 ([`../../LICENSE-APACHE`](../../LICENSE-APACHE)) or MIT ([`../../LICENSE-MIT`](../../LICENSE-MIT)). See [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md) for the workspace architecture.
