# DEPENDENCY_AUDIT.md — Dependency Audit & `no_std` Compliance Policy

## 1. Policy Overview

To support `#![no_std]` + `alloc` targets, predictable allocation behavior, and panic-free execution on untrusted inputs, every external dependency introduced into production crates MUST be documented with its exact `no_std` configuration, untrusted-input exposure, security posture, and `cargo vet` audit status.

## 2. Verification Tooling & `cargo vet` Criteria

| Check | Command | Current Status (2026-12-27) |
| :--- | :--- | :--- |
| Supply-chain vetting | `cargo vet --locked` | **PASS** (`29 fully audited, 82 exempted`; all 16 core crates covered by `[policy.*]`; `icu_locale_core`, `miniz_oxide`, and `ucd-trie` source-audited for `safe-to-deploy` + `security-reviewed` with narrowed `panic-free`-only exemptions) |
| RustSec advisories (workspace) | `cargo audit --deny warnings` | **PASS** (0 vulnerabilities across 134 workspace + third-party crates; 1,691 advisories loaded) |
| RustSec advisories (fuzz) | `cargo audit --deny warnings --file fuzz/Cargo.lock` | **PASS** (0 vulnerabilities across 141 fuzz + third-party crates; 1,691 advisories loaded) |
| Licenses / bans / sources | `cargo deny check` | **PASS** (`advisories ok, bans ok, licenses ok, sources ok`) |

### Custom `cargo vet` Criteria (`supply-chain/audits.toml` & `supply-chain/config.toml`)
- **`security-reviewed`**: Clean `build.rs` and proc-macro behavior, no known RustSec advisories, `unsafe` blocks reviewed or `#![forbid(unsafe_code)]`, and untrusted-input DoS / memory-safety boundaries assessed.
- **`panic-free`**: Free of reachable panics in non-test production runtime code under AI-DFDL's active features (no unguarded `.unwrap()`, `.expect()`, `panic!()`, `todo!()`, `unimplemented!()`, `unreachable!()`, unchecked indexing/slicing, or unbounded recursion on untrusted inputs).
- **Per-crate `[policy.*]` enforcement**:
  - All 16 core `#![no_std]` crates (`dfdl-core`, `dfdl-encodings`, `dfdl-expression`, `dfdl-hir`, `dfdl-infoset`, `dfdl-io`, `dfdl-kernel`, `dfdl-layers`, `dfdl-parser`, `dfdl-regex`, `dfdl-schema`, `dfdl-sir`, `dfdl-types`, `dfdl-unparser`, `dfdl-validator`, `dfdl-xml`): require `["safe-to-deploy", "security-reviewed", "panic-free"]` (`pest_derive` edge scoped to `["safe-to-run", "security-reviewed"]` on `dfdl-core`, `dfdl-expression`, `dfdl-hir`, `dfdl-schema`, and `dfdl-sir`).
  - `dfdl-jit`: requires `["safe-to-deploy", "security-reviewed"]` (host-only Cranelift is excluded from `panic-free` and out of core audit scope).

> **Note**: Audit criteria are only assigned when source code was actually read and verified. Remaining third-party crates carry annotated `[[exemptions.*]]` in `supply-chain/config.toml` recording exact non-test scan metrics and why they remain open.

## 3. Current Workspace Dependency Inventory

### Core `#![no_std]` + `alloc` Production Dependencies

| Crate | Locked Version | Target Crates | Purpose | `no_std` | Direct Untrusted Input | `cargo vet` & Audit Status (2026-12-22) |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `core` / `alloc` | rustc stdlib | All core crates (`dfdl-encodings` has zero third-party deps) | Language primitives & fallible alloc (`try_reserve`) | Yes | Yes | Builtin |
| `xmlparser` | `0.13.6` | `dfdl-xml` | Streaming XML tokenization (direct `dfdl-parser` dep removed; `stringAsXml` routed through `dfdl-xml`) | Yes (`default-features = false`) | Yes (raw XML & string payloads) | **Audited** `[safe-to-deploy, security-reviewed, panic-free]`. `#![forbid(unsafe_code)]`, 1,292 non-test LOC; single `str::from_utf8(text).unwrap()` (`src/stream.rs:234`) verified reachable only on 6 static ASCII literals in `src/lib.rs`. |
| `pest` / `pest_derive` | `2.9.2` | `dfdl-core`, `dfdl-sir` | PEG parser for DFDL expressions, entities, number & calendar patterns | Yes (`default-features = false`) | Yes (runtime dynamic expressions/patterns) | `pest_derive`: **Audited** `[safe-to-run, security-reviewed]`. `pest`: **Exempted** (21,888 non-test LOC; `unw=5, exp=17, pan=19, unr=11`). **Phase 2 hardened (`AUD-F09`)**: `MAX_PEST_INPUT_BYTES = 65_536` and `pest::set_call_limit(100_000)` enforced across all 5 grammars. |
| `ucd-trie` | `0.1.7` | `pest` (transitive) | Static Unicode trie lookup | Yes (`no_std`) | Indirect | **Audited** `[safe-to-deploy, security-reviewed]` (2026-12-27; `panic-free` exempted). Full `src/lib.rs` read: 0 `unsafe`, no `build.rs`, 0 fs/net/env/process I/O, 0 `unwrap`/`expect`/`panic`; direct static-table slice indexing at `src/lib.rs:95,101,108,109`. |
| `miniz_oxide` | `0.8.9` | `dfdl-layers` | `gzip` / raw DEFLATE layer transform | Yes (`default-features = false`, `with-alloc`) | Yes (compressed layer payloads) | **Audited** `[safe-to-deploy, security-reviewed]` (2026-12-27; `panic-free` exempted). `#![forbid(unsafe_code)]`, no `build.rs`, 0 fs/net/env/process I/O; `unreachable!()` at `src/inflate/core.rs:1446` and `try_into().unwrap()` at `src/deflate/core.rs:1188,1200` and `src/deflate/buffer.rs:49-51`. **Phase 3 hardened (`AUD-F18`)**: upfront `MAX_GZIP_DECOMPRESSED_BYTES`, heap-boxed `CompressorOxide`, `try_reserve_exact`, stall guard. |
| `adler2` | `2.0.1` | `miniz_oxide` (transitive) | Adler-32 checksum | Yes (`no_std`) | Yes (via inflate) | **Audited** `[safe-to-deploy, security-reviewed, panic-free]`. `#![forbid(unsafe_code)]`, 164 non-test LOC, 0 unwrap/expect/panic/unreachable; `algo.rs` bounds & mod-65521 arithmetic verified. |
| `regex-syntax` | `0.8.11` | `dfdl-regex` | Unicode property/category tables for DFDL §19 regexes | Yes (`default-features = false`, `unicode-*`) | Indirect (pattern character classes via `unicode.rs`) | **Exempted** (42,482 non-test LOC; `unw=75, exp=6, pan=11, unr=19`). **Phase 3 hardened (`AUD-F18`)**: `64`-byte ASCII allowlist in `resolve_unicode_property`, `72`-byte snippet cap, and `ParserBuilder::new().nest_limit(4)` in `resolve_regex_syntax_class`. |
| `jiff` / `jiff-core` | `1.1.1` | `dfdl-kernel` | IANA rearguard TZDB & DST offset resolution (`Unlicense OR MIT`) | Yes (`default-features = false`, `alloc`, `tzdb-bundle-always`; `jiff/std` disabled) | Yes (timezone IDs & calendar dates) | **Exempted** (`jiff`: 32,626 LOC, `unw=103, exp=81, pan=15, unr=11, tod=1, unsafe=79`; `jiff-core`: 7,299 LOC, `unw=30, exp=15, pan=1, unr=2, unsafe=1`). **Phase 3 hardened (`AUD-F18`)**: `jiff/std` removed from `dfdl-kernel` so host `TZ`/`TZDIR` env & `/usr/share/zoneinfo` FS reads are disabled; `64`-byte ASCII allowlist in `lookup_bundled_iana`. |
| `jiff-tzdb` | `1.0.0` | `jiff` (transitive) | Bundled static IANA TZif data | Yes (`no_std`) | Indirect | **Audited** `[safe-to-deploy, security-reviewed]` (gap exemption for `panic-free` propagation). Pure static data; 0 `unsafe`, 0 unwrap/expect/panic/unreachable; static table indexing at `lib.rs:126-127`. |
| `icu_datetime` | `2.4.0` | `dfdl-kernel` | ICU calendar formatting/parsing (`compiled_data`) | Yes (`default-features = false`, `compiled_data`) | Yes (calendar strings) | **Exempted** (18,886 non-test LOC; ICU4X denies `unwrap_used`/`expect_used`/`panic`/`indexing_slicing`; explicit `#[allow]` sites pending review). |
| `icu_locale_core` | `2.4.0` | `dfdl-kernel` | Locale parsing (`calendarLanguage`) | Yes (`default-features = false`, `alloc`) | Yes (locale tags) | **Audited** `[safe-to-deploy, security-reviewed]` (2026-12-27; `panic-free` exempted). Inspected all 5 `unsafe` sites (`src/parser/mod.rs:30,69`, `src/extensions/other/mod.rs:161`, `src/helpers.rs:82,277`), no `build.rs`, 0 fs/net/env/process I/O. |
| `icu_locale_fallback` | `2.4.0` | `dfdl-kernel` | ICU locale fallback data & iterator | Yes (`default-features = false`, `compiled_data`) | Indirect | **Audited** `[safe-to-deploy, security-reviewed, panic-free]`. Denies `unwrap_used`/`expect_used`/`panic`/`indexing_slicing`, 427 non-test LOC, 0 panics, 1 covariant lifetime `transmute` (`src/lib.rs:149`). |
| `icu_provider` | `2.4.0` | `dfdl-kernel` | ICU baked data provider | Yes (`default-features = false`, `baked`) | No | **Exempted** (3,299 non-test LOC; denies `unwrap_used`/`expect_used`/`panic`/`indexing_slicing`; 3 `#[allow]` sites, 19 `unsafe`). |
| `icu_*_data` (6 crates) | `2.4.0` | `icu_*` (transitive) | Baked CLDR 49.0.0 static data modules | Yes (`no_std`) | No | **Audited** `[safe-to-deploy, security-reviewed, panic-free]`. 24 LOC wrappers + 11-line `build.rs` checking only `ICU4X_DATA_DIR`; 0 `unsafe`, 0 panics. |
| `core_maths`, `zerofrom`, `stable_deref_trait`, `potential_utf` | `0.1.1`, `0.1.8`, `1.2.1`, `0.1.6` | `icu_*` (transitive) | Core math wrappers, zero-copy traits, UTF-8 byte wrappers | Yes (`no_std`) | Indirect | **Audited** `[safe-to-deploy, security-reviewed, panic-free]`. Full source/unsafe sites verified clean (`core_maths` delegates to exempted `libm`). |

### Host / `std`-Only Production Dependencies

| Crate | Locked Version | Target Crates | Purpose | `no_std` | Direct Untrusted Input | `cargo vet` & Audit Status (2026-12-22) |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `cranelift` (+ `cranelift-codegen-shared`, `cranelift-control`) | `0.137.1` | `dfdl-jit` | Facade, shared constants, zero-sized control plane | Yes (`no_std` subset) | No | **Audited** `[safe-to-deploy, security-reviewed]` (excluded from `panic-free` by host JIT policy). |
| `cranelift-codegen`, `cranelift-jit`, `cranelift-module`, `cranelift-frontend`, `cranelift-native` (+ transitive) | `0.137.1` | `dfdl-jit` | Native x86_64/AArch64 machine code JIT emission & executable memory (`region`, `memmap2`) | No (`std`-only) | No (consumes validated `JitRecordLayout`) | **Exempted** `[safe-to-deploy, security-reviewed]`. High panic density (`cranelift-codegen`: `unw=539, exp=123, pan=116, unr=190`); `JitRecordLayout::validate()` gates IR emission. |

### Duplicate Crate Versions in `Cargo.lock` (`deny.toml` `multiple-versions = "deny"` with explicit `skip`)
- `hashbrown`: `0.16.1` (`gimli`) & `0.17.1` (`cranelift-*`, `indexmap`, `regalloc2`, `wasmtime-internal-core`) — host JIT only.
- `mach2`: `0.4.3` (`region`) & `0.6.0` (`cranelift-native`) — host JIT only.
- `syn`: `2.0.119` (`pest_generator`) & `3.0.10` (`displaydoc`, `yoke-derive`, `zerofrom-derive`, `zerovec-derive`, `synstructure`, `jiff-static`, `serde_derive`) — compile-time proc-macros only.
- `windows-sys`: `0.52.0` (`region`) & `0.61.2` (`cranelift-jit`, `wasmtime-internal-jit-icache-coherence`) — host JIT Windows-only.

## 4. Third-Party Dependency Policy

Production core crates (`dfdl-encodings`, `dfdl-xml`, `dfdl-regex`, `dfdl-types`, `dfdl-io`, `dfdl-infoset`, `dfdl-core`, `dfdl-sir`, `dfdl-kernel`, `dfdl-expression`, `dfdl-hir`, `dfdl-parser`, `dfdl-unparser`, `dfdl-validator`, `dfdl-schema`, `dfdl-layers`) MUST:
- Disable `std` default features (`default-features = false`) so `--no-default-features` compiles cleanly on `thumbv7m-none-eabi`.
- Enforce permissive-only licenses (`MIT`, `Apache-2.0`, `Apache-2.0 WITH LLVM-exception`, `Unicode-3.0`, `Zlib`) via `deny.toml` (`cargo deny check licenses bans sources`), and reject unmaintained/yanked/vulnerable crates (`cargo audit --deny warnings`).
- Pass `cargo vet check --locked` with explicit `supply-chain/audits.toml` records (no silent blanket exemptions for new dependencies).
- Track open panic-audit gaps and DoS hardening items (see `reviews/review_dependency_audit_20261222_112938.md`) prior to safety-critical / 0.1.0 release.
