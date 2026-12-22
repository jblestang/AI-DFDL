# dfdl-layers

Concrete DFDL and Apache Daffodil `dfdlx:layer` transform implementations (`#![no_std]` + `alloc` by default).

## Overview & Architecture Role

- **Workspace layer:** Layer 4 — layer transform implementations (see [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md)).
- **Environment:** `#![no_std]` + `alloc` by default (`std` enables `init` via `std::sync::Once`), `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`.
- **Responsibilities:** Implements concrete in-place framing/validation and stream-transform layers and registers them into `dfdl_core::kernel::layer::LayerRegistry`, keeping `dfdl-core` decoupled from specific transform implementations.

## Key Modules & APIs

- Registration: `register_all(&mut LayerRegistry)` for `#![no_std]` / isolated registries, and `init()` (under `std`) for the process-wide default registry.
- In-place framing & validation layers (`LayerParseInput::InPlace`):
  - `fixed_length` (`fixedLength`), `boundary_mark` (`boundaryMark`), `ipv4_checksum` (`IPv4Checksum`), `check_digit` (`checkDigit`).
- Stream-transform layers (`LayerParseInput::Transformed`):
  - `byteswap` (`twoByteSwap`, `fourByteSwap`, `byteSwap`), `gzip` (`gzip`), `base64` (`base64_MIME`), `linefold` (`lineFolded_IMF`), `ais` (`aisPayloadArmor`, `aisPayloadArmoring`).
- Test-only layers (compiled under `#[cfg(any(test, feature = "test-layers"))]`):
  - `stl` (`stlBombOutLayer`, `stlOk1`–`stlOk4`, `allTypesLayer`) and `gps_sps` (`parityLayer`, `parityLayerHOW`).

## Features & Dependencies

- **Features:** `default = []`, `std = ["dfdl-core/std"]`, `test-layers = []`.
- **Dependencies:** `dfdl-core` and `miniz_oxide` (`0.8`, `default-features = false`, `features = ["with-alloc"]`).

## Usage / Commands

```bash
cargo check --no-default-features -p dfdl-layers
cargo test -p dfdl-layers
```

## License

Dual-licensed under Apache License 2.0 ([`../../LICENSE-APACHE`](../../LICENSE-APACHE)) or MIT ([`../../LICENSE-MIT`](../../LICENSE-MIT)). See [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md) for the workspace architecture.
