# dfdl-xml

Panic-free, bounded streaming XML 1.0 pull-parser with Namespaces in XML 1.0 resolution (`#![no_std]` + `alloc`).

## Overview & Architecture Role

- **Workspace layer:** Layer 0 — leaf crate (no internal workspace dependencies; see [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md)).
- **Environment:** `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`.
- **Responsibilities:** Provides streaming XML tokenization, entity and character-reference decoding, and namespace resolution for DFDL schema compilation and test suites without pulling in `std`.
- **Key invariants:**
  - Rejects `<!DOCTYPE>` and `<!ENTITY>` declarations to prevent XXE and entity-expansion attacks.
  - Enforces configurable ceilings (`XmlReaderLimits`) on nesting depth, attribute count, and token sizes.
  - Returns typed `XmlError` diagnostics with source locations instead of panicking on malformed XML.

## Key Modules & APIs

- `reader`: stateful pull-parser (`XmlReader`) enforcing XML 1.0 and Namespaces 1.0 rules.
- `event`: streaming events (`XmlEvent`), attributes (`Attribute`), and owned/borrowed qualified names (`XmlQName`, `QNameRef`).
- `limits`: defensive resource bounds and namespace-strictness settings (`XmlReaderLimits`).
- `error`: diagnostic types (`XmlError`, `XmlErrorKind`, `XmlErrorMessage`, `SourceLocation`, `XmlResult`).

## Features & Dependencies

- **Features:** `default = []`, `std = []`.
- **Dependencies:** `xmlparser` (`0.13`, `default-features = false`).

## Usage / Commands

```bash
cargo check --no-default-features -p dfdl-xml
cargo test -p dfdl-xml
```

## License

Dual-licensed under Apache License 2.0 ([`../../LICENSE-APACHE`](../../LICENSE-APACHE)) or MIT ([`../../LICENSE-MIT`](../../LICENSE-MIT)). See [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md) for the workspace architecture.
