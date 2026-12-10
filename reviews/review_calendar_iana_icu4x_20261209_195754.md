# Multi-Domain Code Review: Generic IANA/DST (`chrono-tz`) & Unicode CLDR (`ICU4X`) Calendar Support

**Date:** 2026-12-09 19:57:54 +0100
**Files Added/Modified:**
- `crates/dfdl-core/Cargo.toml`
- `crates/dfdl-core/src/kernel/parser/calendar/tz.rs` (new, 199 lines)
- `crates/dfdl-core/src/kernel/parser/calendar/locale.rs` (new, 498 lines)
- `crates/dfdl-core/src/kernel/parser/calendar/mod.rs`
- `crates/dfdl-core/src/kernel/parser/calendar/iso.rs`
- `crates/dfdl-core/src/kernel/parser/calendar/format.rs` (reduced by 641 net lines)
- `crates/dfdl-core/src/kernel/parser/calendar/parse.rs` (reduced by 363 net lines)
- `crates/dfdl-core/src/kernel/parser/calendar/tests.rs`

---

## 1. Rust, `#![no_std]`, and Workspace Lint Safety

- **`#![no_std]` + `alloc` compatibility:** All added crates (`chrono` with `default-features = false, features = ["alloc"]`, `chrono-tz` with `default-features = false`, `icu_datetime` `default-features = false, features = ["compiled_data"]`, `icu_locale_core` `default-features = false, features = ["alloc"]`, `icu_locale_fallback` `default-features = false, features = ["compiled_data"]`, `icu_provider` `default-features = false, features = ["baked"]`) compile cleanly under `cargo check -p dfdl-core --no-default-features` (exits `0`, 0 warnings).
- **Strict workspace lints:** `cargo clippy --workspace --all-targets -- -D warnings` exits `0` with 0 warnings (no `unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, or `arithmetic_side_effects`). Arithmetic on `chrono` durations converts via `i32::try_from(...).ok()?` and `saturating_add`.

---

## 2. IANA TZDB & DST Accuracy (`tz.rs`)

- **Full official IANA TZDB:** Replaced the ~165-line manual zone table and 4 hard-coded `DstRule` closures in `format.rs` with `chrono_tz::Tz::from_str` (`tz.rs`), supporting ~600 IANA zones (`Europe/Dublin`, `Australia/Lord_Howe`, `Asia/Kathmandu`, `America/Santiago`, `GMT0`, `Etc/GMT±N`, etc.) including historical rule changes (pre-2007 vs post-2007 US/NZ) and future schedules.
- **Negative-DST & Southern-hemisphere handling:** `iana_standard_offset_minutes` evaluates both Jan 15 and Jul 15 total offsets (`base + dst`) via `iana_total_offset_minutes` and takes `jan.min(jul)`, returning `0` (not `+60`) for `Europe/Dublin` when `calendarObserveDST = "no"` or in `lookup_tz_standard_offset_minutes`, while returning `+60` in summer when `calendarObserveDST = "yes"`.
- **CLDR/DFDL non-IANA alias preservation:** Kept a compact ~20-arm match table solely for non-IANA fixed/metazone abbreviations (`EDT`, `EST`, `BST`, `CEST`, `IST`, `JST`, `usnyc`, `uslax`, `"Eastern Standard Time"`, etc.) plus `MULTI_WORD_TZ_ALIASES` shared with `parse.rs`.

---

## 3. Unicode CLDR & DFDL §13.11 Conformance (`locale.rs`)

- **200+ BCP-47 locales via baked CLDR providers:** Replaced duplicated 5-locale (`en`, `de`, `es`, `fr`, `ru`) arrays in `format.rs` and `parse.rs` with shared helpers in `locale.rs` querying `DatetimeNamesMonthGregorianV1`, `DatetimeNamesWeekdayV1`, `DatetimeNamesYearGregorianV1`, and `DatetimeNamesDayperiodV1` via `LocaleFallbacker` (UTS #35 inheritance: e.g. `es-MX -> es -> und`, `pt-BR -> pt -> und`, `de_DE -> de -> und`).
- **Format (`M`/`E`/`G`/`a`) vs Standalone (`L`/`c`) distinction:** Explicitly selects CLDR standalone marker attributes (`3s`, `4s`, `5s`, `6s`) vs formatting attributes (`3`, `4`, `5`, `6`), falling back cleanly to format attributes and `en`.
- **Case- & space-insensitive parsing:** `match_prefix_unicode_ci` treats Unicode whitespace (`' '`, `\u{00A0}`, `\u{202F}`) uniformly and matches abbreviated stems with or without trailing `.`. When `calendarLanguage` is specified, strict locale isolation is enforced; German unit assertions align with modern CLDR (`"Okt. 2026"`, `"n. Chr. PM"`) while legacy `"vorm."`/`"nachm."` input remains accepted for German parsing.
- **Quarter (`Q`/`q`) consolidation:** `format_quarter_wide` and `match_quarter_wide` are shared from `locale.rs` rather than duplicated across `format.rs` and `parse.rs`.

---

## 4. Binary/Compile Tradeoff & Performance Notes

- Using ICU4X `compiled_data` + `chrono-tz` embeds baked CLDR tries and IANA TZDB tables statically in `dfdl-core` (adding zero runtime I/O or OS tzdata dependency and keeping `#![no_std]` intact) at the cost of increased clean-build time (~1.5–2 min initial dependency compile) and binary size.
- Hot paths inside calendar formatting/parsing do not allocate extra lookup tables; CLDR lookups are zero-copy borrows over static `Baked` `VarZeroVec` payloads (`O(log |locales|)` fallback).

---

## 5. Verification Results (Post-Final-Edit)

- `cargo check -p dfdl-core --no-default-features`: **exits `0`** (0 warnings).
- `cargo clippy --workspace --all-targets -- -D warnings`: **exits `0`** (0 warnings across all 10 workspace crates).
- `cargo test --workspace --exclude dfdl-tests`: **exits `0`**:
  - `dfdl-core`: **499 passed** unit tests + **4 passed** doc-tests
  - `dfdl-schema`: **188 passed**
  - `dfdl-example`: **6** unit + **7** `integration_tests` + **29** `test_adexp` + **9** `test_stanag5602_simple` passed
  - `dfdl-payload-generator`: **20** `test_payload_generator` passed
  - `dfdl-regex`: **18 passed**
  - `dfdl-benchmark`: **16 passed**
  - `dfdl-jit`: **15** unit + **1** `test_dump_assembly` + **2** `test_faketdl_comparison` passed
  - `dfdl-dump`: **11 passed**, 2 pre-existing `#[ignore]` benchmarks
  - `dfdl-layers`: **10 passed**
  - `dfdl-xml`: **9 passed**
- `cargo test --release -p dfdl-tests`: **exits `0`** (**185 passed, 0 failed, 2 pre-existing `#[ignore]`**: `test_dfdlschema_gps_sps` and `test_dfdlschema_pcap2`), including `test_apache_daffodil_official_tdml_suite`, `test_dfdlschema_jpeg`, `test_dfdlschema_pcap`, `test_dfdlschema_png`, and `test_dfdlschema_mil_std_2045`.
