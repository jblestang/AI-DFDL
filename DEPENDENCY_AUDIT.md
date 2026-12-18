# DEPENDENCY_AUDIT.md — Dependency Audit & `no_std` Compliance Policy

## 1. Policy Overview

To support `#![no_std]` + `alloc` targets, predictable allocation behavior, and panic-free execution on untrusted inputs, every external dependency introduced into production crates MUST be documented with its exact `no_std` configuration, untrusted-input exposure, and audit status.

## 2. Dependency Audit Criteria

Each dependency entry documents:
1. **Name & Locked Version**: Crate name and version verified in `Cargo.lock`.
2. **Target Crates**: Workspace crates depending on it.
3. **`no_std` Support**: Whether `default-features = false` compiles cleanly on bare-metal `thumbv7m-none-eabi`.
4. **Direct Untrusted Input**: Whether the crate directly parses raw untrusted wire/XML/expression input.
5. **Audit Status**: Explicitly distinguishes **build-verified (`no_std` / bare-metal compiled)** from **full third-party source panic audit** (never claim a third-party crate is source-audited unless its source was actually audited).

## 3. Current Workspace Dependency Inventory

### Core `#![no_std]` + `alloc` Production Dependencies

| Crate | Locked Version | Target Crates | Purpose | `no_std` (`thumbv7m-none-eabi`) | Direct Untrusted Input | Audit Status |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `core` / `alloc` | rustc stdlib | All core crates (`dfdl-encodings` has zero third-party deps) | Language primitives & fallible alloc (`try_reserve`) | Yes | Yes | Builtin |
| `xmlparser` | `0.13.6` | `dfdl-xml`, `dfdl-core` | Streaming XML tokenization & `stringAsXml` check | Yes (`default-features = false`) | Yes (raw XML & string payloads) | Build-verified `no_std`; source panic-audit pending re-verification for `0.13.6` |
| `pest` / `pest_derive` | `2.9.2` | `dfdl-core` | PEG parser for DFDL expressions, entities, number & calendar patterns | Yes (`default-features = false`) | Yes (runtime dynamic expressions/patterns) | Build-verified `no_std`; third-party source panic-audit **pending** |
| `jiff` (with `jiff-core`, `jiff-tzdb`) | `1.1.1` (`jiff-core` `1.1.1`, `jiff-tzdb` `1.0.0`) | `dfdl-core` | Bundled IANA rearguard TZDB & DST offset resolution (`calendarTimeZone`, `calendarObserveDST`); `Unlicense OR MIT` | Yes (`default-features = false`, `alloc`, `tzdb-bundle-always`; optional `std` cache) | Yes (timezone identifiers & calendar dates) | Build-verified `no_std` (`thumbv7m-none-eabi`); third-party source panic-audit **pending** |
| `icu_datetime` | `2.4.0` | `dfdl-core` | ICU calendar formatting/parsing (`compiled_data`) | Yes (`default-features = false`, `compiled_data`) | Yes (calendar strings) | Build-verified `no_std`; third-party source panic-audit **pending** |
| `icu_locale_core` | `2.4.0` | `dfdl-core` | Locale parsing (`calendarLanguage`) | Yes (`default-features = false`, `alloc`) | Yes (locale tags) | Build-verified `no_std`; third-party source panic-audit **pending** |
| `icu_locale_fallback` | `2.4.0` | `dfdl-core` | ICU locale fallback data | Yes (`default-features = false`, `compiled_data`) | Indirect | Build-verified `no_std`; third-party source panic-audit **pending** |
| `icu_provider` | `2.4.0` | `dfdl-core` | ICU baked data provider | Yes (`default-features = false`, `baked`) | No | Build-verified `no_std`; third-party source panic-audit **pending** |
| `regex-syntax` | `0.8.11` | `dfdl-regex` | Unicode property/category tables for DFDL §19 regexes | Yes (`default-features = false`, `unicode-*`) | Indirect (pattern character classes) | Build-verified `no_std`; third-party source panic-audit **pending** |
| `miniz_oxide` | `0.8.9` | `dfdl-layers` | `gzip` / deflate layer transform | Yes (`default-features = false`, `with-alloc`) | Yes (compressed layer payloads) | Build-verified `no_std`; third-party source panic-audit **pending** |

### Host / `std`-Only Production Dependencies

| Crate | Locked Version | Target Crates | Purpose | `no_std` | Direct Untrusted Input | Audit Status |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `cranelift` (+ `cranelift-jit`, `cranelift-module`, `cranelift-frontend`, `cranelift-native`) | `0.137.1` | `dfdl-jit` | Native x86_64/AArch64 machine code JIT emission | No (`std`-only) | No (consumes validated `JitRecordLayout` / `CompiledSchema`) | Host-only; `JitRecordLayout::validate()` enforces bounds & scalar width invariants prior to emission |

## 4. Third-Party Dependency Policy

Production core crates (`dfdl-encodings`, `dfdl-core`, `dfdl-xml`, `dfdl-schema`, `dfdl-regex`, `dfdl-layers`) MUST:
- Disable `std` default features (`default-features = false`) so `--no-default-features` compiles cleanly on `thumbv7m-none-eabi`.
- Enforce permissive-only licenses (`MIT`, `Apache-2.0`, `Apache-2.0 WITH LLVM-exception`, `Unicode-3.0`, `Zlib`) via `deny.toml` (`cargo deny check licenses bans sources`), and reject unmaintained/yanked/vulnerable crates (`cargo audit --deny warnings`).
- Track any new third-party dependency in this table before release, distinguishing build-verified `no_std` status from completed source-level panic audits.
- Treat any transitive panic-audit gaps (`pest`, `jiff`, `icu_*`, `regex-syntax`, `miniz_oxide`) as open qualification items prior to 0.1.0 / safety-critical deployment.
