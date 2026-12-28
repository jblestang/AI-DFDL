# dfdl-unparser

Streaming suspension-replay DFDL 1.0 unparser engine with reusable `InfosetArena` support (`#![no_std]` + `alloc`).

## Overview & Architecture Role

- **Workspace layer:** Layer 4 — runtime unparser engine (see [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md)).
- **Environment:** `#![no_std]` + `alloc` by default, `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`.
- **Responsibilities:** Serializes an `InfosetDocument` (`UnparserEngine`) or flat `InfosetArena` (`unparse_arena` via `InfosetArenaSource`) into an outgoing `BitWriter` stream according to a compiled `dfdl_sir::SemanticSchema`, suspending and replaying forward `dfdl:outputValueCalc`, `dfdl:contentLength`, and `dfdl:valueLength` expressions.
- **Key invariants:**
  - Operates purely on lowered SIR (`dfdl-hir` is a `[dev-dependencies]` entry only).
  - Byte-aligned `dfdl:bitOrder` transitions per DFDL 1.0 §11.3/§11.4.
  - Checkpoints/rollbacks revert bitstream output, variable mutations, `ovc_values`, and diagnostics while keeping `unparsed_start_bits` anchors intact.
  - Isolates dynamic overrides and suppresses side effects when emitting synthetic `occursCountKind="stopValue"` trailers.

## Key Modules & APIs

- `UnparserEngine` & `unparse_arena`: general document unparser and `InfosetArena` entrypoint delegating via `InfosetArenaSource`.
- `element`: simple-value representation serialization, formatting, validation, and `measure_element_content_bits`.
- `framing`: delimiter resolution (`decode_unparse_delimiter`), entity decoding, padding/trimming, and `fillByte` emission.
- `measure`: `UnparserContentMeasurer`, `MeasurementRequest`, and `UNPARSER_CONTENT_MEASURER`.
- `suspensions`: suspension queues, checkpoints, and undo tracking for forward/backward expressions.
- Internal modules: `arena`, `groups` (sequence/separator unparsing), and `prefix` (`dfdl:lengthKind="prefixed"` sub-writers).

## Features & Dependencies

- **Features:** `default = []`, `std`, `test-helpers`.
- **Dependencies:** `dfdl-core`, `dfdl-expression`, `dfdl-kernel`, and `dfdl-sir` (all with `default-features = false`; zero external dependencies).

## Usage / Commands

```bash
cargo check --no-default-features -p dfdl-unparser
cargo test -p dfdl-unparser
```

## License

Dual-licensed under Apache License 2.0 ([`../../LICENSE-APACHE`](../../LICENSE-APACHE)) or MIT ([`../../LICENSE-MIT`](../../LICENSE-MIT)). See [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md) for the workspace architecture.
