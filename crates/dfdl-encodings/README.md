# dfdl-encodings

DFDL 1.0 §11 and Appendix D character encoding registry and codecs (`#![no_std]` + `alloc`).

## Overview & Architecture Role

- **Workspace layer:** Layer 0 — leaf crate (no internal workspace dependencies; see [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md)).
- **Environment:** `#![no_std]` + `alloc` by default, `#![forbid(unsafe_code)]`, zero external dependencies.
- **Responsibilities:** Resolves DFDL schema encoding names to a `Copy` discriminant enum (`EncodingKind`) and provides static-dispatch codecs for ASCII, UTF-8, UTF-16/UCS-2, UTF-32/UCS-4, ISO-8859-1, ISO-8859-13, CP1252, EBCDIC, and sub-byte/DFI packed encodings.
- **Key invariants:**
  - Unknown encoding names fail explicitly with `EncodingError::UnknownEncoding` rather than falling back to UTF-8 or Latin-1.
  - Per DFDL 1.0 §11, `dfdl:byteOrder` never governs text byte order; unsignaled `UTF-16`/`UCS-2`/`UTF-32`/`UCS-4` resolve to big-endian.
  - Bit-order-qualified encodings expose `EncodingKind::required_bit_order`, which takes precedence over schema `dfdl:bitOrder`.
  - Sub-byte and packed encodings step on 1-bit units (`unit_bits() == 1`, `mandatory_alignment_bits() == 1`), while standard byte encodings use 8-bit mandatory text alignment.

## Key Modules & APIs

- `EncodingKind` and `Encoding` trait (`traits`): `Copy` encoding selector and static-dispatch codec interface.
- `ascii`, `utf8`, `utf16`, `utf32`, `iso8859_1` (`Iso8859_1Encoding`, `Cp1252Encoding`), `iso8859_13`, `ebcdic`, `sub_byte`: concrete character codecs.
- `order`: `EncodingBitOrder` and `EncodingByteOrder`.
- `error`: `EncodingError` and `EncodingResult`.
- Free-function wrappers (`decode_text_bytes`, `encode_text_string`, `find_unmappable_char`, and sub-byte helpers).

## Features & Dependencies

- **Features:** `default = []`, `std = []`.
- **Dependencies:** none (zero external or workspace dependencies).

## Usage / Commands

```bash
cargo check --no-default-features -p dfdl-encodings
cargo test -p dfdl-encodings
```

## License

Dual-licensed under Apache License 2.0 ([`../../LICENSE-APACHE`](../../LICENSE-APACHE)) or MIT ([`../../LICENSE-MIT`](../../LICENSE-MIT)). See [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md) for the workspace architecture.
