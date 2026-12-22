# Dependency Audit Report — AI-DFDL (`cargo vet`, Safety, Security)

**Date**: 2026-12-22 11:29:38 CET  
**Scope**: All 111 third-party crates in `Cargo.lock` (132 total crates including 21 workspace members).  
**Orientation**: Panic-safety (`no-panic`, `no-expect`, `no-unwrap`, checked indexing/slicing, `#![no_std]`, `unsafe` soundness) and cybersecurity (RustSec advisories, supply-chain `build.rs`/proc-macros, untrusted-input DoS/memory-safety, JIT W^X boundary, license/source policy).  
**Constraint**: Read-only audit of workspace source; updates limited to `supply-chain/audits.toml`, `supply-chain/config.toml`, `DEPENDENCY_AUDIT.md`, and this report.

---

## 1. Executive Summary & Scorecard

| Metric | Before | After | Status |
| :--- | :--- | :--- | :--- |
| `cargo vet check --locked` | 0 audited / 111 blanket exempted | **28 fully audited / 83 exempted** (31 total audit entries; 3 with narrow transitive-propagation gap exemptions) | **PASS** (exit 0) |
| Custom `cargo vet` criteria | None (`safe-to-deploy` only) | `panic-free` + `security-reviewed` enforced via `[policy.*]` | **ACTIVE** |
| `cargo audit --deny warnings` | — | 0 vulnerabilities (132 deps, 1,683 RustSec advisories) | **PASS** (exit 0) |
| `cargo deny check licenses bans sources` | — | `bans ok, licenses ok, sources ok` | **PASS** (exit 0) |
| `cargo deny check advisories` | — | Fails in `cargo-deny 0.18.5` (`unsupported CVSS version: 4.0` on `RUSTSEC-2026-0073.md`) | **TOOLING GAP** (upgrade `cargo-deny`) |
| `build.rs` supply-chain review | Unreviewed | All 27 crates with `build.rs` inspected — 0 network calls, 0 suspicious execs | **CLEAN** |
| Proc-macro I/O review | Unreviewed | All 7 proc-macro crates inspected — only `jiff-static` reads local TZ file at compile time | **CLEAN** |
| Duplicate crate versions | Untracked | 4 duplicates (`hashbrown`, `mach2`, `syn`, `windows-sys`) — none in `no_std` runtime | **LOW** |

> **Key takeaway**: No active CVEs or malicious supply-chain code were found. Among direct core dependencies, **`xmlparser 0.13.6`**, **`adler2 2.0.1`**, **`icu_locale_fallback 2.4.0`**, and the **6 `icu_*_data 2.4.0` crates** were verified panic-free and security-reviewed. The highest-priority actionable risks are **unbounded `pest` recursion / missing call limit in `dfdl-core`** (P0 DoS / stack overflow), **`miniz_oxide` `deflate_raw` reachable `panic!`/`unwrap()`** (P1), **`jiff/std` implicit host env/FS reads** (P1), **`ucd-trie` unchecked static-table indexing** (P2), and **`cargo-deny 0.18.5` CVSS 4.0 incompatibility** (P2).

---

## 2. Core `#![no_std]` Runtime Dependency Scan (39 Crates)

Counts below are non-test production code only (line/block comments, string literals, and `#[cfg(test)]` items stripped; disabled feature modules `icu_datetime/src/{chrono,jiff,ixdtf}.rs` excluded). Note that Rust/ICU4X crates may still contain `#[cfg(feature = "...")]` or macro-expansion hits inside `src/` outside `#[cfg(test)]`.

| Crate | Ver | LOC | `build.rs` | `no_std` | `unsafe` Policy / Count | `unw` | `exp` | `pan` | `unr` | `tod` | `asr` | `das` | Clippy `deny(...)` | `cargo vet` Status |
| :--- | :--- | ---: | :---: | :---: | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :--- | :--- |
| `adler2` | 2.0.1 | 164 | . | Y | **forbid** (0) | 0 | 0 | 0 | 0 | 0 | 0 | 0 | — | **Audited** (`pf,sr,std`) |
| `calendrical_calculations` | 0.2.4 | 3,362 | . | Y | 0 | 0 | 0 | 2 | 0 | 0 | 60 | 40 | unw,exp,pan,idx | Exempted |
| `core_maths` | 0.1.1 | 412 | . | Y | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | — | **Audited** (`pf,sr,std`) |
| `either` | 1.19.0 | 1,286 | . | Y | 2 | 6 | 0 | 4 | 0 | 0 | 28 | 0 | — | Exempted |
| `fixed_decimal` | 0.7.3 | 6,617 | . | Y | 1 | 338* | 3 | 0 | 1 | 0 | 659 | 29 | unw,exp,pan,idx | Exempted |
| `icu_calendar` | 2.4.0 | 10,684 | . | Y | 1 | 409* | 14* | 21 | 1 | 0 | 123 | 36 | unw,exp,pan,idx | Exempted |
| `icu_calendar_data` | 2.4.0 | 24 | Y | Y | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | — | **Audited** (`pf,sr,std`) |
| `icu_datetime` | 2.4.0 | 18,886 | . | Y | 6 | 51* | 1 | 1 | 8 | 10 | 55 | 27 | unw,exp,pan,idx | Exempted |
| `icu_datetime_data` | 2.4.0 | 24 | Y | Y | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | — | **Audited** (`pf,sr,std`) |
| `icu_decimal` | 2.4.0 | 1,269 | . | Y | 0 | 4 | 1 | 0 | 0 | 0 | 1 | 0 | unw,exp,pan,idx | Exempted |
| `icu_decimal_data` | 2.4.0 | 24 | Y | Y | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | — | **Audited** (`pf,sr,std`) |
| `icu_locale_core` | 2.4.0 | 4,965 | . | Y | 6 | 86* | 1 | 7 | 1 | 0 | 67 | 7 | unw,exp,pan,idx | Exempted |
| `icu_locale_fallback` | 2.4.0 | 427 | . | Y | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 3 | unw,exp,pan,idx | **Audited** (`pf,sr,std`) |
| `icu_locale_fallback_data` | 2.4.0 | 24 | Y | Y | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | — | **Audited** (`pf,sr,std`) |
| `icu_pattern` | 0.5.1 | 1,960 | . | Y | 5 | 7 | 0 | 0 | 4 | 0 | 5 | 28 | unw,exp,pan,idx | Exempted |
| `icu_plurals` | 2.4.0 | 2,823 | . | Y | 13 | 14 | 17 | 1 | 1 | 0 | 10 | 4 | unw,exp,pan,idx | Exempted |
| `icu_plurals_data` | 2.4.0 | 24 | Y | Y | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | — | **Audited** (`pf,sr,std`) |
| `icu_provider` | 2.4.0 | 3,299 | . | Y | 19 | 11* | 8* | 2 | 2 | 0 | 39 | 2 | unw,exp,pan,idx | Exempted |
| `icu_time` | 2.4.0 | 3,080 | . | Y | 0 | 21 | 0 | 0 | 1 | 0 | 9 | 17 | unw,exp,pan,idx | Exempted |
| `icu_time_data` | 2.4.0 | 24 | Y | Y | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | — | **Audited** (`pf,sr,std`) |
| `jiff` | 1.1.1 | 32,626 | . | . | 79 | 103 | 81 | 15 | 11 | 1 | 40 | 26 | — | Exempted |
| `jiff-core` | 1.1.1 | 7,299 | . | Y | 1 | 30 | 15 | 1 | 2 | 0 | 20 | 24 | — | Exempted |
| `jiff-tzdb` | 1.0.0 | 807† | . | Y | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | — | **Audited** (`sr,std`; gap `pf`) |
| `libm` | 0.2.16 | 10,956 | Y | Y | 55 | 7 | 0 | 4 | 6 | 11 | 41 | 20 | `forbid(unsafe_op_in_unsafe_fn)` | Exempted |
| `litemap` | 0.8.3 | 1,727 | . | Y | 0 | 19 | 8 | 4 | 0 | 0 | 49 | 0 | unw,exp,pan,idx | Exempted |
| `miniz_oxide` | 0.8.9 | 4,152 | . | Y | **forbid** (0) | 6 | 0 | 1 | 2 | 0 | 13 | 23 | — | Exempted |
| `pest` | 2.9.2 | 21,888 | . | Y | 0 | 5 | 17 | 19 | 11 | 0 | 18 | 5 | — | Exempted |
| `potential_utf` | 0.1.6 | 430 | . | Y | 9 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | unw,exp,pan,idx | **Audited** (`pf,sr,std`) |
| `regex-syntax` | 0.8.11 | 42,482 | . | . | 0 | 75 | 6 | 11 | 19 | 0 | 43 | 0 | — | Exempted |
| `smallvec` | 1.16.5 | 2,853 | . | Y | 80 | 29 | 5 | 5 | 0 | 0 | 215 | 3 | — | Exempted |
| `stable_deref_trait` | 1.2.1 | 68 | . | Y | 25 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | — | **Audited** (`pf,sr,std`) |
| `tinystr` | 0.8.5 | 1,268 | . | Y | 21 | 0 | 0 | 1 | 0 | 0 | 4 | 1 | unw,exp,pan,idx | Exempted |
| `ucd-trie` | 0.1.7 | 6,898 | . | Y | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | — | Exempted |
| `writeable` | 0.6.4 | 1,458 | . | Y | 3 | 0 | 2 | 0 | 0 | 0 | 19 | 3 | unw,exp,pan,idx | Exempted |
| `xmlparser` | 0.13.6 | 1,292 | . | Y | **forbid** (0) | 1 | 0 | 0 | 0 | 0 | 0 | 2 | — | **Audited** (`pf,sr,std`) |
| `yoke` | 0.8.4 | 1,120 | . | Y | 90 | 0 | 0 | 0 | 0 | 0 | 19 | 2 | unw,exp,pan,idx | Exempted |
| `zerofrom` | 0.1.8 | 211 | . | Y | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | unw,exp,pan,idx | **Audited** (`pf,sr,std`) |
| `zerotrie` | 0.2.5 | 3,491 | . | Y | 7 | 7 | 0 | 12 | 5 | 0 | 13 | 38 | **deny(unsafe)** + unw,exp,pan,idx | Exempted |
| `zerovec` | 0.11.9 | 8,299 | . | Y | 229 | 72 | 25 | 11 | 11 | 1 | 50 | 63 | unw,exp,pan,idx | Exempted |

*Legend*: `pf` = `panic-free`, `sr` = `security-reviewed`, `std` = `safe-to-deploy`.  
`*` Many ICU4X hits occur inside `#[cfg(feature = "testing")]`, `#[cfg(any(test, ...))]`, `src/tests/`, `src/samples.rs`, or `databake` / `serde` helper modules that are NOT compiled under AI-DFDL's `compiled_data` + `baked` features — ICU4X crates enforce `#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]` at the crate root.  
`†` `jiff-tzdb` places `lib.rs` (205 lines) and `tzname.rs` (602 lines) at the crate root rather than `src/`.

---

## 3. Deep-Dive Findings by Direct Dependency

### 3.1 `xmlparser 0.13.6` (`dfdl-xml`, `dfdl-parser`) — VERIFIED CLEAN
- `#![no_std]`, `#![forbid(unsafe_code)]`, 1,292 non-test LOC.
- Single `.unwrap()` in the entire crate: `xmlparser-0.13.6/src/stream.rs:234` (`let expected = str::from_utf8(text).unwrap();`).
- Verified all 6 callers of `skip_string()` in `xmlparser-0.13.6/src/lib.rs` (lines 625, 635, 640, 712, 745, 905): all pass hardcoded static ASCII byte literals (`b"?>"`, `b"version"`, `b"1."`, `b"-->"`, `b"?>"`, `b"]]>"`).
- `curr_byte_unchecked` (`src/stream.rs:130`) and `next_byte` (`src/stream.rs:144`) are guarded by `!self.at_end()` / `self.pos + 1 >= self.end`.
- Verdict: Certified `["safe-to-deploy", "security-reviewed", "panic-free"]`.

### 3.2 `adler2 2.0.1` & `miniz_oxide 0.8.9` (`dfdl-layers`) — MIXED
- **`adler2 2.0.1`**: `#![no_std]`, `#![forbid(unsafe_code)]`, 164 non-test LOC, 0 `unwrap`/`expect`/`panic!`/`unreachable!`. `src/algo.rs` bounds (`bytes.split_at(bytes.len() - bytes.len() % 4)`, `chunks_exact(4)`) and `u32` overflow bounds (`CHUNK_SIZE = 5552 * 4`, `% 65521`) mathematically verified safe. Certified `["safe-to-deploy", "security-reviewed", "panic-free"]`.
- **`miniz_oxide 0.8.9`**: `#![forbid(unsafe_code)]`, 4,152 non-test LOC.
  - **Inflate path** (`crates/dfdl-layers/src/gzip.rs:155,353-365`):
    - `inflate_raw` correctly enforces `decompress_to_vec_with_limit(bytes, MAX_GZIP_DECOMPRESSED_BYTES)` (zip-bomb mitigation).
    - `gzip_decompress_with_limit` streams into a 4 KiB stack buffer with cumulative `checked_add` cap check and stall detection (`bytes_consumed == 0 && bytes_written == 0`).
    - Non-test panics in `src/inflate/core.rs`: `unreachable!()` at lines 1106 and 1446 (exhaustive 2-bit / 1..=3 internal invariants), `debug_assert!` at line 1119 (`out_pos.checked_add(match_len).unwrap() <= out_slice.len()` — debug builds only).
  - **Deflate path** (`crates/dfdl-layers/src/gzip.rs:185` → `miniz_oxide/src/deflate/mod.rs:112-158`):
    - **Finding [P1 — Safety]**: `compress_to_vec` calls `panic!("Bug! Unexpectedly failed to compress!")` (`deflate/mod.rs:153`), performs unchecked slice indexing (`&mut output[out_pos..]`, `&input[bytes_in..]`), unchecked `output.len() * 2` growth without an upper limit (`deflate/mod.rs:149`), and `HashBuffers::default()` uses 3 `.unwrap()` calls (`deflate/buffer.rs:49-51`).
    - `deflate/core.rs:1186,1188,1200` contain `assert!(end < LZ_DICT_FULL_SIZE)` and two `.try_into().unwrap()` calls on masked dict offsets.
  - Verdict: Remains exempted pending full panic-free audit / fallible `compress` wrapper replacement.

### 3.3 `pest 2.9.2` + `ucd-trie 0.1.7` (`dfdl-core`) — HIGH PRIORITY
- **Finding [P0 — Security / DoS & Crash]**: No call site in `crates/dfdl-core/src/` sets `pest::set_call_limit(...)` or caps input length before invoking `PestParser::parse(...)` (verified zero hits for `set_call_limit`, `MAX_EXPR`, `MAX_ENTITY`, `MAX_PATTERN`):
  - `crates/dfdl-core/src/expr/parser.rs:106,684` (`dfdl_expression.pest` has recursive rules `COMMENT`, `if_expr`, `unary`, `primary` `(` `expr` `)`, `fn_call`, `predicate`). Deeply nested inputs like `((((...))))` or `(: (: ... :) :)` can cause **unbounded call-stack recursion (stack overflow abort)** in both `pest` and `build_expr`.
  - `crates/dfdl-core/src/expr/properties/entity_parser.rs:363,409,455,526`
  - `crates/dfdl-core/src/schema/common/calendar_pattern.rs:299`
  - `crates/dfdl-core/src/schema/common/number_pattern.rs:411,1257,1780,2068,2132`
- **`pest 2.9.2`**: 21,888 non-test LOC, 0 `unsafe`, but `unw=5, exp=17, pan=19, unr=11, asr=18` (including `parser_state.rs:1544,1577` `.expect("peek/pop on empty stack")` and `position.rs:105` `panic!`).
- **`ucd-trie 0.1.7`**: 0 `unwrap`/`expect`/`panic!`/`unsafe`, **but** `TrieSetSlice::contains` (`src/lib.rs:95,101,108,109`) performs direct slice indexing (`tree1_level1[cp >> 6]`, `tree2_level2[leaf as usize]`, `tree3_level2[i]`, `tree3_level3[leaf as usize]`). Safe on compiler-generated static tries from `ucd-generate`, not panic-free-by-construction.
- **`pest_derive 2.9.2`**: 12-LOC proc-macro wrapper, 0 `unsafe`, 0 direct I/O — certified `["safe-to-run", "security-reviewed"]`.

### 3.4 `regex-syntax 0.8.11` (`dfdl-regex`) — MEDIUM PRIORITY
- 42,482 non-test LOC, 0 `unsafe`, `unw=75, exp=6, pan=11, unr=19, asr=43`.
- Call sites in `crates/dfdl-regex/src/unicode.rs`:
  - Line 252: `resolve_regex_syntax_class(snippet)` calls `regex_syntax::parse(snippet)` (default Unicode flags). Currently called with static shorthands (`r"\d"`, `r"\s"`, `r"\w"`) and property snippets; ensure no untrusted arbitrary pattern text reaches `regex_syntax::parse` without strict allowlisting and length/nesting limits (note `regex-syntax` enforces its own default `nest_limit = 250`).
  - Line 390: `try_is_word_character(ch).unwrap_or_else(...)` — properly fallible.
- Verdict: Remains exempted pending targeted audit of `src/unicode.rs`, `src/ast/parse.rs`, and `src/hir/translate.rs`.

### 3.5 `jiff 1.1.1` + `jiff-core 1.1.1` + `jiff-tzdb 1.0.0` (`dfdl-core`) — MEDIUM PRIORITY
- **AI-DFDL call sites** (`crates/dfdl-core/src/kernel/shared/calendar/tz.rs`):
  - Line 96: `TimeZoneDatabase::bundled().get(name).ok()?` with exact-case `iana_name() == Some(name)` and `!tz.is_unknown()` checks.
  - Lines 221, 247, 288, 396: fallible `DateTime::new`, `Date::new`, and exhaustive `AmbiguousOffset` match handling.
- **Finding [P1 — Security / Determinism]**: `dfdl-core`'s `std` feature (`crates/dfdl-core/Cargo.toml`) enables `jiff/std`, which pulls in `std::env::var_os("TZ")`, `std::env::var_os("TZDIR")`, `std::fs::read`, and `std::fs::read_link` (`/usr/share/zoneinfo`, `/etc/localtime`) inside `jiff`. Although `tz.rs` uses `TimeZoneDatabase::bundled()`, disabling unneeded `jiff/std` FS/env access (or isolating host tz caching) reduces attack surface and improves determinism.
- **`jiff 1.1.1` / `jiff-core 1.1.1`**: Large LOC (32.6k / 7.3k) with `unsafe=79/1`, `unw=103/30`, `exp=81/15`, `pan=15/1`, `unr=11/2`, `tod=1` (`src/tz/zic.rs:135`, not compiled/called in bundled mode).
- **`jiff-tzdb 1.0.0`**: Pure embedded static TZif data (205 lines `lib.rs`, 602 lines `tzname.rs`), 0 `unsafe`, 0 unwrap/expect/panic/unreachable. Certified `["safe-to-deploy", "security-reviewed"]` (kept out of `panic-free` due to direct slice indexing at `lib.rs:126-127`).

### 3.6 ICU4X 2.4.0 Stack (`dfdl-core`) — WELL-HARDENED
- **AI-DFDL call sites**: Only `crates/dfdl-core/src/kernel/shared/calendar/locale.rs` (`Locale::try_from_str`, `LocaleFallbacker::new()`, `DataProvider::<M>::load(&Baked, req)`). No OS/filesystem locale queries.
- **Strong lint discipline**: `icu_datetime`, `icu_locale_core`, `icu_locale_fallback`, `icu_provider`, `icu_calendar`, `icu_time`, `icu_decimal`, `icu_plurals`, `icu_pattern`, `fixed_decimal`, `calendrical_calculations`, `litemap`, `tinystr`, `writeable`, `potential_utf`, `yoke`, `zerofrom`, `zerotrie`, `zerovec` ALL enforce `#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic))]`.
- **Certified**:
  - 6× `icu_*_data 2.4.0`, `zerofrom 0.1.8`, `potential_utf 0.1.6`, `icu_locale_fallback 2.4.0`, `stable_deref_trait 1.2.1`, `core_maths 0.1.1` → `["safe-to-deploy", "security-reviewed", "panic-free"]`.
  - `zerofrom-derive 0.1.8` → `["safe-to-run", "security-reviewed"]`.
- **Open audit items** (exact `#[allow]` escape hatches to review in next pass):
  - `icu_calendar`: 8 `#[allow]` sites (`src/types.rs:632`, `east_asian_traditional.rs:948,1113`, `hijri.rs:565`, 4× `*_data.rs`).
  - `icu_datetime`: `#[allow(clippy::indexing_slicing)]` in `src/format/numeric_override.rs:63,83`, plus 10 `unimplemented!` in `src/provider/fields/components.rs` & `skeleton/error.rs` (schema/skeleton provider paths; verify unreachable via `Baked`).
  - `icu_locale_core`: 1 `#[allow(clippy::unwrap_used)]` at `src/helpers.rs:374`.
  - `icu_provider`: 3 `#[allow]` sites (`marker.rs:370`, `request.rs:354`, `buf/serde.rs:95`) and 19 `unsafe` sites.
  - `zerovec`: `src/varzerovec/owned.rs:6-9` disables all 4 lints (`#![allow(...)]`) and has 229 `unsafe` sites (primarily ULE/slice-transmute internals).

### 3.7 Host-Only JIT Stack (`dfdl-jit` + `cranelift 0.137.1`) — ISOLATED
- Confirmed `dfdl-jit` is NOT depended upon by any of the 14 core `#![no_std]` crates.
- `crates/dfdl-jit/src/compiler/structure.rs:162,520` both enforce `layout.validate()?` before Cranelift IR emission.
- `crates/dfdl-jit/src/compiler/mod.rs` contains the FFI boundary (`JitCodecFn`, `Send`/`Sync` impls, `read_unaligned`/`write_unaligned` pointer ops) and `structure.rs:476,755` transmutes finalized code pointers from executable memory managed by `cranelift-jit` / `region` / `memmap2`.
- High panic density inside `cranelift-codegen` (`unw=539, exp=123, pan=116, unr=190`) and `regalloc2` (`unw=81, exp=9, pan=20, unr=15`) means **untrusted schemas compiled via `dfdl-jit` could trigger compiler panics (DoS)** if validation misses an edge case. Host-only policy excludes `dfdl-jit` from `panic-free` while requiring `["safe-to-deploy", "security-reviewed"]`.

---

## 4. Supply-Chain `build.rs`, Proc-Macros & Duplicate Versions

- **All 27 `build.rs` scripts audited**:
  - `icu_*_data` (6): 11 lines each; only check `ICU4X_DATA_DIR` env var and emit `rustc-cfg`.
  - `windows_*_0.52.6` (7): 8 lines each; only emit `cargo:rustc-link-search=native=...`.
  - `anyhow`, `proc-macro2`, `quote`, `serde`, `serde_core`, `target-lexicon`, `portable-atomic-util`, `libc`: standard `rustc --version` / probe invocations only.
  - `cranelift-codegen`: invokes `git` for version info and writes generated code to `OUT_DIR`.
  - `cranelift-isle`: writes generated ISLE source to `OUT_DIR`.
  - `cranelift-assembler-x64`, `libm`, `portable-atomic`, `wasmtime-internal-core`: no external process or filesystem mutations outside `OUT_DIR`.
  - **Zero network requests, zero downloads, zero obfuscated code.**
- **All 7 proc-macro crates audited**: `displaydoc`, `pest_derive`, `serde_derive`, `yoke-derive`, `zerofrom-derive`, `zerovec-derive` have `io_os=0`; `jiff-static` reads TZ data from disk at compile time (`src/lib.rs:90`).
- **Duplicate crate versions** (`Cargo.lock`):
  - `hashbrown` (`0.16.1` via `gimli`, `0.17.1` via Cranelift/indexmap/regalloc2) — host JIT only.
  - `mach2` (`0.4.3` via `region`, `0.6.0` via `cranelift-native`) — host JIT only.
  - `syn` (`2.0.119` via `pest_generator`, `3.0.10` via ICU4X/`jiff-static`/`serde_derive`) — compile-time only.
  - `windows-sys` (`0.52.0` via `region`, `0.61.2` via `cranelift-jit`/icache) — host JIT Windows-only.

---

## 5. Prioritized Remediation Roadmap

| Priority | Item | Location | Recommended Action |
| :--- | :--- | :--- | :--- |
| **P0** | Unbounded `pest` recursion & missing call limit (stack-overflow DoS) | `crates/dfdl-core/src/expr/parser.rs:106,684`, `entity_parser.rs`, `calendar_pattern.rs`, `number_pattern.rs` | Enforce explicit input-length & nesting-depth caps before `PestParser::parse`, and set `pest::set_call_limit` where supported (note `pest` call-limit feature is `std`/thread-local — add a manual bracket/comment depth pre-pass for `no_std`). |
| **P1** | `miniz_oxide::deflate::compress_to_vec` reachable `panic!`/`unwrap()` & unbounded output resize | `crates/dfdl-layers/src/gzip.rs:185` (`miniz_oxide/src/deflate/mod.rs:149,153`) | Replace `compress_to_vec` with streaming `deflate::core::compress` using a bounded output cap (`try_reserve`) and `Result` error return. |
| **P1** | `dfdl-core/std` enables `jiff/std` (`TZ`/`TZDIR` env & FS reads) | `crates/dfdl-core/Cargo.toml` | Evaluate whether `jiff/std` is actually needed (since `tz.rs` uses `TimeZoneDatabase::bundled()`). Remove if unused to eliminate ambient host FS/env access. |
| **P2** | `cargo-deny 0.18.5` fails parsing `CVSS:4.0` advisories | Local/CI tooling (`RUSTSEC-2026-0073.md`) | Upgrade `cargo-deny` to a release supporting CVSS 4.0 so `cargo deny check` runs all 4 checks (`advisories licenses bans sources`). |
| **P2** | `regex-syntax` input boundary verification | `crates/dfdl-regex/src/unicode.rs:252` | Audit all callers of `resolve_regex_syntax_class` to confirm only controlled internal snippets reach `regex_syntax::parse`. |
| **P2** | ICU4X `#[allow]` & `unsafe` deep review | `icu_calendar`, `icu_datetime`, `icu_locale_core`, `icu_provider`, `zerovec` | Review the enumerated `#[allow]` sites and `zerovec` `unsafe` invariants to promote additional ICU4X crates from exempted to audited in `supply-chain/audits.toml`. |
| **P2** | Duplicate `syn`/`hashbrown`/`mach2`/`windows-sys` | Upstream (`pest_generator`, `gimli`, `region`) | Monitor upstream releases; no `no_std` runtime impact today. |
| **P3** | `cargo-vet 0.10.5` panic in `suggest` without `--no-registry-suggestions` | `cargo-vet` CLI (`storage.rs:837`) | Upgrade `cargo-vet` when available; use `cargo vet check --locked` and `--no-registry-suggestions` in CI. |
