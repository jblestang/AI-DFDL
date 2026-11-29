# Multi-Domain Review: Complete Removal of the `regex` Crate Dependency

**Date**: 2026-11-29T19:10:00+01:00  
**Scope**: `Cargo.lock`, `crates/dfdl-regex`, `crates/dfdl-core`, `crates/dfdl-schema`  
**Status**: COMPLETED & VERIFIED  

---

## 1. Summary of Changes

Removed the external `regex` crate (along with its transitive `regex-automata` and `aho-corasick` dependencies in `Cargo.lock`) across the entire workspace. Both **DFDL 1.0 Section 19 regular expressions** and **W3C XML Schema 1.0 Part 2 `xs:pattern` facets** now execute exclusively on `dfdl-regex`'s native `#![no_std]` + `alloc` bytecode VM (`regex-syntax` retained solely for Unicode property tables).

### Files Updated
- [crates/dfdl-regex/Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/Cargo.toml): Removed `regex` dependency; narrowed `std` feature to `["regex-syntax/std"]`.
- [crates/dfdl-regex/src/error.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/error.rs): Removed `From<regex::Error>`.
- [crates/dfdl-regex/src/compiler.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/compiler.rs): Removed `CompiledEngine` linear lowering; added [`validate_xsd_pattern`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/compiler.rs#L140-L185) rejecting lookarounds, atomic groups, possessive quantifiers, and backreferences for `xs:pattern` facets.
- [crates/dfdl-regex/src/vm.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/vm.rs): Added [`VmScratch`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/vm.rs#L48-L82) buffer reuse across candidate start positions in [`vm_search_from`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/vm.rs#L89-L119) to avoid per-offset heap reallocations.
- [crates/dfdl-regex/src/lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/lib.rs): Unified `DfdlRegex` on [`Program`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/compiler.rs#L19-L29), added [`DfdlRegex::new_xsd_pattern`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/lib.rs#L191-L194) and [`DfdlRegex::xsd_with_options`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/lib.rs#L199-L210), and added [`xsd_pattern_rejects_lookaround_and_matches_full_string`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/lib.rs#L714-L742).
- [crates/dfdl-core/Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/Cargo.toml) & [crates/dfdl-schema/Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/Cargo.toml): Removed `regex` dependencies.
- [crates/dfdl-core/src/schema/ir.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir.rs#L1303-L1324): Replaced `regex::Regex` in `validate_value_detailed` with [`DfdlRegex::new_xsd_pattern`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/lib.rs#L191-L194) and `re.is_full_match(str_rep)`.

---

## 2. Verification Results

- **Dependency & Lockfile Audit**: Confirmed `Cargo.lock` contains **zero** entries for `regex`, `regex-automata`, or `aho-corasick`.
- **Compilation & `#![no_std]`**:
  - `RUSTFLAGS="-D warnings" cargo check --workspace`: **passed** (0 warnings).
  - `RUSTFLAGS="-D warnings" cargo check -p dfdl-regex --no-default-features`, `--features std`, and `dfdl-core --no-default-features`: **passed** (0 warnings).
  - `cargo clippy -p dfdl-regex --no-deps --all-targets -- -D warnings`: **passed** (0 warnings).
- **Test Suites** (`RUSTFLAGS="-D warnings"`):
  - `dfdl-regex`: **15 passed**, 0 failed
  - `dfdl-core`: **304 unit + 4 doc-tests passed**, 0 failed
  - `dfdl-schema`: **121 passed**, 0 failed
  - `dfdl-jit`: **12 passed** (9 unit + 3 integration), 0 failed
  - `dfdl-benchmark`: **16 passed**, 0 failed
  - `dfdl-xml`: **9 passed**, 0 failed
  - `dfdl-tests` (filtered `pattern`/`regex`/`facet` + `hexBinaryLengthKindPattern01` + `regexLookaheadFail2`): **11 passed**, 0 failed (155 other tests filtered out).
