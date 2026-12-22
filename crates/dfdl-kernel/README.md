# dfdl-kernel

Direction-agnostic DFDL 1.0 runtime execution primitives for numbers, ICU calendars, timezones, coercion, delimiters, and framing (`#![no_std]` + `alloc`).

## Overview & Architecture Role

- **Workspace layer:** Layer 3c — shared runtime primitives (see [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md)).
- **Environment:** `#![no_std]` + `alloc` by default, `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`.
- **Responsibilities:** Isolates heavy runtime formatting and localization logic shared across `dfdl-expression`, `dfdl-parser`, and `dfdl-unparser` into one focused crate above `dfdl-core` and `dfdl-sir`.
- **Boundary invariant:** Sole workspace owner of `icu_datetime`, `icu_locale_core`, `icu_locale_fallback`, `icu_provider`, and `jiff`.

## Key Modules & APIs

- `shared::binary_scalar`: shared binary scalar encoding/decoding helpers.
- `shared::calendar`: ICU-backed calendar parsing/formatting and `jiff` timezone resolution.
- `shared::coercion`: shared scalar type coercion helpers.
- `shared::delimiters`: delimiter matching utilities.
- `shared::framing`: shared framing and alignment helpers.
- `shared::numbers`: number pattern normalization, formatting, and parsing.
- `shared::rounding`: decimal/floating-point rounding helpers.

## Features & Dependencies

- **Features:** `default = []`, `std`, `test-helpers = ["std", "dfdl-core/test-helpers", "dfdl-sir/test-helpers"]`.
- **Dependencies:** `dfdl-core`, `dfdl-infoset`, `dfdl-io`, `dfdl-sir`, `dfdl-types`, `icu_datetime` (`2.4`), `icu_locale_core` (`2.4`), `icu_locale_fallback` (`2.4`), `icu_provider` (`2.4`), and `jiff` (`1.1`, `tzdb-bundle-always`), all with `default-features = false`.

## Usage / Commands

```bash
cargo check --no-default-features -p dfdl-kernel
cargo test -p dfdl-kernel
```

## License

Dual-licensed under Apache License 2.0 ([`../../LICENSE-APACHE`](../../LICENSE-APACHE)) or MIT ([`../../LICENSE-MIT`](../../LICENSE-MIT)). See [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md) for the workspace architecture.
