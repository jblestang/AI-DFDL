# Wave 2 Technical Debt Remediation Review

- **Timestamp:** `2026-12-22 16:06:36 +01:00`
- **Branch:** `chore/remove-unused-crates` (existing uncommitted changes preserved)
- **Baseline:** [review_coupling_remediation_20261222_151346.md](file:///Users/jean-baptiste/AI-DFDL/reviews/review_coupling_remediation_20261222_151346.md)
- **Domains Reviewed:** Architecture & Coupling, Rust & `#![no_std]` Safety, DFDL 1.0 Conformance & Timezone Parity, Verification & Maintainability

---

## 1. Architecture & Coupling

| Metric | Before Wave 2 | After Wave 2 |
| --- | --- | --- |
| Crate cycles (normal) | `0` | `0` |
| Crate cycles (normal + dev) | `0` | `0` |
| `dfdl-hir` → `dfdl-kernel` dependency | Direct (`10` call sites across `4` files) | **Removed (`0` references in `crates/dfdl-hir/`)** |
| `pest` / `pest_derive` owners | `dfdl-core`, `dfdl-sir`, `dfdl-kernel` | **`dfdl-core`, `dfdl-sir` (dropped from `dfdl-kernel`)** |
| `icu_*` / `jiff` owners | `dfdl-kernel` only | `dfdl-kernel` only |
| `dfdl-expression` intra-crate cycles | `context <-> functions` | **0 cycles** |
| `dfdl-unparser` intra-crate cycles | `element <-> framing` | **0 cycles** |
| `dfdl-sir` / `dfdl-kernel` / `dfdl-encodings` / `dfdl-jit` / `dfdl-schema` cycles | `0` | **0 cycles** |
| `#[allow(clippy::too_many_arguments)]` workspace-wide | `0` | `0` (only grep match is a doc comment in `groups/ordered/mod.rs:132`) |

### Key Decoupling Decisions
- **`dfdl-hir` → `dfdl-kernel` elimination:**
  - Pure coercion, literal-token, and nil-sizing helpers moved to [coercion.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/common/coercion.rs) (1,676 lines); `SemanticTerm` wrappers remain in [dfdl-kernel/src/shared/coercion.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-kernel/src/shared/coercion.rs) (276 lines) with full `pub use` re-exports (including `is_valid_decimal_lexical`).
  - Compile-time calendar validators and `calendar_props.pest` moved to [calendar_props.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/common/calendar_props.rs) (1,192 lines post-rustfmt) with strictly sorted static tables `IANA_TIMEZONE_NAMES` (598 exact-case zones from `jiff`'s bundled TZDB, excluding `"Etc/Unknown"`) and `CLDR_DFDL_TZ_ALIASES` (35 aliases). [iso.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-kernel/src/shared/calendar/iso.rs) slimmed to 129 lines and re-exports the validators.
  - Dropped `dfdl-kernel` from [crates/dfdl-hir/Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-hir/Cargo.toml), dropped `pest`/`pest_derive` from [crates/dfdl-kernel/Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-kernel/Cargo.toml), and removed the edge from [ARCHITECTURE.md](file:///Users/jean-baptiste/AI-DFDL/ARCHITECTURE.md).
- **`dfdl-expression` (`context <-> functions`):**
  - Moved `context.rs` → `context/mod.rs`, `functions/registry.rs` → `context/registry.rs`, `functions/test_udfs.rs` → `context/test_udfs.rs`; kept `pub use crate::context::registry;` in `functions/mod.rs`. Zero `crate::functions` references remain under `crates/dfdl-expression/src/context/`.
- **`dfdl-unparser` (`element <-> framing`):**
  - Moved `NibblePackedSpec` and `UnparserEngine::write_nibble_packed_bytes` from `element/binary/` into [nibble_packed.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/framing/nibble_packed.rs) (175 lines), re-exported through `element/binary/mod.rs`. Zero `crate::element` references remain under `crates/dfdl-unparser/src/framing/`.

### Monolith Splits (All 7 Targeted Files)
1. **`dfdl-parser/src/calendar/parse.rs` (3,718 lines)** → `parse/{mod.rs (275), pattern_scan.rs (909), pattern_resolve.rs (864), timezone.rs (861), implicit.rs (980)}`
2. **`dfdl-encodings/src/lib.rs` (3,426 lines)** → `lib.rs (179), kind.rs (1,044), encoding_impl.rs (1,003), dispatch.rs (394), tests.rs (845)`
3. **`dfdl-jit/src/lib.rs` (3,279 lines)** → `lib.rs (395), tests/{mod.rs (121), decode_encode.rs (870), guards_and_bounds.rs (1,060), parity_and_gates.rs (824)}`
4. **`dfdl-hir/src/lowering/mod.rs` (3,117 lines)** → `mod.rs (1,291), invariants.rs (517), term_lowering.rs (925), wire_bounds.rs (409)`
5. **`dfdl-unparser/src/framing.rs` (2,948 lines)** → `framing/{mod.rs (379), delimiters.rs (986), escapes.rs (200), prefix.rs (959), prefix_payload.rs (476), nibble_packed.rs (175)}`
6. **`dfdl-schema/src/compiler/elements.rs` (2,732 lines)** → `elements/{mod.rs (1,136), simple_type.rs (1,142), type_names.rs (489)}`
7. **`dfdl-sir/src/common/number_pattern.rs` (2,599 lines)** → `number_pattern/{mod.rs (1,138), compile.rs (601), diagnostics.rs (685), tests.rs (193)}`

---

## 2. Rust & `#![no_std]` Safety

- **Zero new `unsafe` code, zero new external dependencies, zero new `#[allow(...)]` attributes.**
- Pre-existing test-module `#[allow(clippy::unwrap_used)]` / `#[allow(clippy::expect_used, clippy::unwrap_used)]` attributes on `dfdl-encodings/src/lib.rs`, `dfdl-jit/src/lib.rs`, and `dfdl-sir/src/common/number_pattern/mod.rs` were preserved verbatim when moving `mod tests` into separate files.
- Fixed 4 `clippy::indexing_slicing` violations in our newly added TZDB parity test by using `.first()` / `.get(1)` instead of `w[0]` / `w[1]`.
- All **16** core `#![no_std]` crates (`dfdl-types`, `dfdl-io`, `dfdl-encodings`, `dfdl-regex`, `dfdl-xml`, `dfdl-infoset`, `dfdl-core`, `dfdl-sir`, `dfdl-kernel`, `dfdl-expression`, `dfdl-hir`, `dfdl-schema`, `dfdl-parser`, `dfdl-unparser`, `dfdl-validator`, `dfdl-layers`) check cleanly with `--no-default-features` and **0 warnings**.
- `dfdl-sir/src/common/` maintains zero imports from `crate::semantic::*`, keeping `dfdl-sir` acyclic.

---

## 3. DFDL 1.0 Conformance & Timezone Parity

- **TZDB Parity Guard:** `dfdl_kernel::shared::calendar::tz::tests::sir_iana_tz_table_matches_jiff_bundled_tzdb` asserts that:
  1. `IANA_TIMEZONE_NAMES` is strictly sorted and matches the exact set of bundled `jiff` IANA zones passing `lookup_bundled_iana` (598 entries).
  2. `CLDR_DFDL_TZ_ALIASES` is strictly sorted and every entry resolves via `resolve_tz_name` (35 entries).
  3. `"Etc/Unknown"` and lowercase `"america/new_york"` are rejected; `"America/New_York"` and `"Z"` are accepted.
- **OGF DFDL 1.0 Conformance:** `cargo test -p dfdl-tests --lib ogf_dfdl10_conformance` passed **9/9**.
- **Calendar Pattern Semantics:** Stage 1 (`scan_calendar_pattern_fields`) and Stage 2 (`resolve_calendar_fields_to_iso`) communicate via `ParsedCalendarFields<'a>`, preserving all era, week-year, leap-year, AM/PM, DST gap/fold, and `strict_no_trim` semantics verbatim.

---

## 4. Verification Evidence

| Check | Result |
| --- | --- |
| `rustfmt --edition 2021` on all modified/created `.rs` files | **PASS** (`FMT_OK`) |
| `cargo check --workspace --all-targets` | **PASS** (`0` warnings) |
| 16-crate `cargo check -p <crate> --no-default-features` | **PASS** (`16/16`, `0` warnings) |
| `cargo clippy --workspace --all-targets -- -D warnings` | **PASS** (`0` warnings, `0` errors) |
| `cargo test --workspace --exclude dfdl-tests --quiet` | **PASS** (all 22 crates green; 7 pre-existing `#[ignore]` tests) |
| `cargo test -p dfdl-tests --lib ogf_dfdl10_conformance` | **PASS** (`9/9`) |
| `cargo test --release -p dfdl-tests --test '*'` | **PASS** (`17/17` binaries, `141/141` tests) |
| `graft build` | **PASS** (`507` files, `7,963` nodes, `15,017` edges) |
| Disk free space (`df -h .`) | `27 GiB` available |

---

## 5. Remaining Observations (Non-Blocking Follow-Ups)

1. **`crates/dfdl-sir/src/common/coercion.rs` (1,676 lines):** Cleanly moved from `dfdl-kernel` and well under the 2.5k threshold, though it could be split later into `coercion/{mod.rs, ivc.rs, literal_nil.rs}` if further trimmed.
2. **`crates/dfdl-sir/src/common/calendar_props.rs` (1,192 lines post-rustfmt):** The static `IANA_TIMEZONE_NAMES` list wrapped one entry per line under `rustfmt`; extracting the raw constant slice into a dedicated `iana_zones.rs` file would keep the validator logic under ~550 lines.
3. **Pre-existing non-Wave-2 items (untouched):**
   - Remaining intra-crate module cycles outside Wave 2 scope: `dfdl-core` (`expr <-> types`), `dfdl-hir` (`builder <-> ir <-> properties`), `dfdl-infoset` (`calendar <-> iso_calendar <-> value`), `dfdl-parser` (`element <-> numbers`), `dfdl-regex` (`ast <-> compiler <-> parser <-> vm`), `dfdl-xml` (`event <-> reader`).
   - Largest remaining production files: `dfdl-unparser/src/lib.rs` (4,419 lines), `dfdl-parser/src/binary.rs` (3,042 lines), `dfdl-parser/src/arena.rs` (2,971 lines).
   - `dfdl-tests` lib test `test_dfdlschema_jpeg` (`JPEG-main::IMG_2308`) pre-existing `dfdl-regex` 131,072-state cap was not in scope of Wave 2.
