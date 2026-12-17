# Multi-Domain Code & Supply-Chain Review: Migration `chrono` / `chrono-tz` -> `jiff`

- **Date / Timestamp**: `2026-12-16 09:04:29`
- **Scope**:
  - `crates/dfdl-core/Cargo.toml`, `Cargo.lock`
  - `crates/dfdl-core/src/kernel/shared/calendar/tz.rs`
  - `deny.toml`
  - `DEPENDENCY_AUDIT.md`, `ARCHITECTURE.md`

---

## 1. Supply-Chain Security & License Compliance

### Findings
- **PASS — Unmaintained crates eliminated (`chrono`, `chrono-tz`)**:
  - `chrono 0.4.45` (`RUSTSEC-2026-0543`) and `chrono-tz 0.10.4` (`RUSTSEC-2026-0555`) have been completely removed from `crates/dfdl-core/Cargo.toml` and `Cargo.lock` (`cargo tree -i chrono` and `cargo tree -i chrono-tz` return no packages).
  - Unused transitive dependencies (`autocfg`, `num-traits`, `phf`, `phf_shared`, `siphasher`) were automatically pruned from `Cargo.lock`.
- **PASS — Yanked crates remediated (`serde` 1.0.229 -> 1.0.230)**:
  - `serde`, `serde_core`, and `serde_derive` were updated from yanked `1.0.229` to `1.0.230`.
  - `cargo audit --no-fetch --deny warnings` scanned 122 crate dependencies against 1,651 advisories with **0 vulnerabilities, 0 unmaintained, 0 unsound, 0 yanked, and 0 warnings**.
- **PASS — Permissive licenses enforced (`deny.toml`)**:
  - Added `deny.toml` allowing only permissive SPDX licenses (`MIT`, `Apache-2.0`, `Apache-2.0 WITH LLVM-exception`, `Unicode-3.0`, `Zlib`), banning unmaintained/yanked crates, and restricting sources to `crates.io-index`.
  - Newly introduced dependencies are dual-licensed under permissive terms: `jiff 1.1.1`, `jiff-core 1.1.1`, and `jiff-tzdb 1.0.0` (`Unlicense OR MIT`), and target-conditional `portable-atomic 1.15.0` / `portable-atomic-util 0.2.8` (`Apache-2.0 OR MIT`).
  - `cargo deny check licenses bans sources` passed (`bans ok, licenses ok, sources ok`).
  - *Note*: `deny.toml` uses `[bans] wildcards = "allow"` because internal workspace path dependencies do not declare `publish = false` (required by `cargo-deny 0.18.5` for `wildcards = "deny"` even with `allow-wildcard-paths = true`). Non-crates.io sources remain blocked by `[sources] unknown-registry = "deny"` and `unknown-git = "deny"`.

---

## 2. Rust / `#![no_std]` + `alloc` & Panic-Safety Review

### Findings
- **PASS — `#![no_std]` & bare-metal (`thumbv7m-none-eabi`)**:
  - `jiff = { version = "1.1", default-features = false, features = ["alloc", "tzdb-bundle-always"] }` avoids `tz-system`, `tzdb-zoneinfo`, `tzdb-concatenated`, and `std` filesystem/env access in core builds.
  - `jiff/std` is gated strictly behind `dfdl-core`'s optional `std` feature to enable Jiff's in-memory `RwLock` cache on host builds without breaking bare-metal targets.
  - Both `cargo check --no-default-features -p dfdl-core -p dfdl-schema -p dfdl-xml -p dfdl-regex -p dfdl-layers` and `cargo check --target thumbv7m-none-eabi --no-default-features ...` pass cleanly.
- **PASS — Workspace Clippy & Panic-Freedom (`tz.rs`)**:
  - `tz.rs` uses zero `unwrap()`, `expect()`, `panic!()`, unchecked indexing, or unchecked arithmetic (`clippy::arithmetic_side_effects = "deny"` satisfied via `offset.seconds().checked_div(60).unwrap_or(0)` and `.clamp(...)`).
  - `cargo clippy --workspace --all-targets -- -D warnings` passed with zero warnings.
- **PASS — `ResolvedTz` ownership semantics**:
  - `ResolvedTz` removes `Copy` (retained `Clone, Debug, PartialEq, Eq`) because `jiff::tz::TimeZone` holds an `Arc` internally. All callers in `tz.rs` borrow `&TimeZone` cleanly without unnecessary clones.

---

## 3. DFDL 1.0 §13.11 Calendar & DST Semantics Review

### Findings
- **PASS — Deterministic bundled rearguard TZDB**:
  - `lookup_bundled_iana` uses `TimeZoneDatabase::bundled().get(name)` rather than `TimeZone::get(name)` so host `/usr/share/zoneinfo` files cannot alter timezone resolution or inject vanguard-format negative DST flags for `Europe/Dublin`.
- **PASS — Strict case-sensitivity & `Etc/Unknown` rejection**:
  - `lookup_bundled_iana` rejects `tz.is_unknown()` and enforces `tz.iana_name() == Some(name)`, preserving exact-case validation (e.g., rejecting `"america/new_york"` and `"Etc/Unknown"` while accepting `"UTC"`, `"GMT0"`, `"Etc/GMT+5"`, `"America/New_York"`).
- **PASS — Gaps, Folds, and `calendarObserveDST = "no"`**:
  - `AmbiguousOffset::Gap` rejects (`None`) when `reject_gap == true` (Strict) and selects post-gap `after` offset when `reject_gap == false` (Lax).
  - `AmbiguousOffset::Fold` selects `before` (earlier pre-fold offset), matching previous `chrono-tz` `LocalResult::Ambiguous(off, _)` behavior.
  - `iana_standard_offset_minutes_at` queries `to_offset_info(ts).dst().is_std()`, falling back across neighboring transitions (`preceding(ts).take(4)` / `following(ts).take(4)`), accurately resolving permanent mid-year shifts (`Europe/Moscow` 2014-05 `+240` vs 2014-11 `+180`), negative-DST rearguard zones (`Europe/Dublin` `0`), and southern hemisphere DST (`Pacific/Auckland` Jan `+720`, `Australia/Lord_Howe` Jan `+630`).
- **PASS — Bounds & invalid civil dates**:
  - Out-of-range years (`< -9999` or `> 9999`) and invalid civil dates (e.g., `2023-02-30`) fall back to `iana_standard_offset_minutes_at(&tz, 2020, 1, 15)` without panicking, preserving existing behavior.

---

## 4. Verification Summary

- `cargo check --workspace --all-targets`: **PASS**
- `cargo clippy --workspace --all-targets -- -D warnings`: **PASS**
- `cargo check --no-default-features -p dfdl-core -p dfdl-schema -p dfdl-xml -p dfdl-regex -p dfdl-layers`: **PASS**
- `cargo check --target thumbv7m-none-eabi --no-default-features -p dfdl-core -p dfdl-schema -p dfdl-xml -p dfdl-regex -p dfdl-layers`: **PASS**
- `cargo audit --no-fetch --deny warnings`: **PASS** (122 crates, 0 warnings/vulnerabilities)
- `cargo deny check licenses bans sources`: **PASS** (`bans ok, licenses ok, sources ok`)
- `cargo test --workspace -- --skip test_apache_daffodil_official_tdml_suite`: **PASS** (0 failures across all workspace unit, integration, and doc tests)
