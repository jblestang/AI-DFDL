# dfdl-infoset

Pure `#![no_std]` DFDL 1.0 §4 Information Set data model, scalar values, calendars, events, and arena storage.

## Overview & Architecture Role

- **Workspace layer:** Layer 2 — Infoset data model (see [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md)).
- **Environment:** `#![no_std]` + `alloc` by default, `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`.
- **Responsibilities:** Decouples the DFDL Infoset representation—both tree-based (`InfosetDocument`) and flat reusable arena (`InfosetArena`)—from `dfdl-core`'s expression/path metadata and runtime execution engines.

## Key Modules & APIs

- `tree`: `InfosetDocument`, `InfosetElement`, and `InfosetNode` tree representation.
- `arena`: flat, reusable `InfosetArena` storage for low-allocation parsing and unparsing.
- `value` & `simple_type`: `DfdlValue` and `DfdlSimpleType` scalar representations.
- `state`: `ElementState` lifecycle states (absent, no-value, empty, nil, value).
- `events`: streaming `InfosetEvent`, `InfosetEventSink`, and `InfosetSource` interfaces.
- `calendar` & `iso_calendar`: binary and ISO calendar value representations and helpers.
- `pua`: XML 1.0 Private Use Area (PUA) character escaping and unescaping helpers.

## Features & Dependencies

- **Features:** `default = []`, `std = ["dfdl-types/std"]`.
- **Dependencies:** `dfdl-types` (sole dependency).

## Usage / Commands

```bash
cargo check --no-default-features -p dfdl-infoset
cargo test -p dfdl-infoset
```

## License

Dual-licensed under Apache License 2.0 ([`../../LICENSE-APACHE`](../../LICENSE-APACHE)) or MIT ([`../../LICENSE-MIT`](../../LICENSE-MIT)). See [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md) for the workspace architecture.
