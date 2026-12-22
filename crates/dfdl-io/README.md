# dfdl-io

Transactional `#![no_std]` bit/byte I/O streams and low-level binary/packed numeric codecs.

## Overview & Architecture Role

- **Workspace layer:** Layer 2 — physical I/O and wire codecs (see [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md)).
- **Environment:** `#![no_std]` + `alloc` by default, `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`.
- **Responsibilities:** Provides backtracking-capable bitstream reading/writing, byte-source/byte-sink abstractions, alignment and byte/bit-order handling, and physical wire codecs independent of schema IR and infoset representation.

## Key Modules & APIs

- `io`:
  - `bitstream`: transactional `BitReader` and `BitWriter` adapters with checkpoint/rollback support.
  - `byte_order`: byte and bit ordering primitives.
  - `source`: `ByteSource` abstractions (including slice-backed sources).
  - `sink`: `ByteSink` abstractions (including growable vector sinks).
  - `traits`: shared stream traits.
- `codec`:
  - `decimal`: exact arbitrary-precision decimal string helpers.
  - `ibm390`: IBM 390 hexadecimal floating-point codec.
  - `packed`: BCD / packed decimal encoding, decoding, and sign-code parsing.
- Re-exports `BinaryNumberCheckPolicy`, `BitOffset`, and `ByteOffset` from `dfdl-types`.

## Features & Dependencies

- **Features:** `default = []`, `std = ["dfdl-types/std"]`.
- **Dependencies:** `dfdl-types` (sole dependency).

## Usage / Commands

```bash
cargo check --no-default-features -p dfdl-io
cargo test -p dfdl-io
```

## License

Dual-licensed under Apache License 2.0 ([`../../LICENSE-APACHE`](../../LICENSE-APACHE)) or MIT ([`../../LICENSE-MIT`](../../LICENSE-MIT)). See [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md) for the workspace architecture.
