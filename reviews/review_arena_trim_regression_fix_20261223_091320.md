# Direct-Arena `TextTrimKind` Regression Fix Review

- **Timestamp:** `2026-12-23 09:13:20 +0100`
- **Branch / Base Commit:** `chore/remove-unused-crates` (on top of `c546eba`, uncommitted working tree)
- **Scope:** Fix the 5.6× `"InfosetArena roundtrip (64B Track)"` regression (`2.91 µs` → `529 ns`) and the `W2a` 1-byte steady-state allocation introduced around `AUD-H02`.

---

## 1. Root Causes Fixed

1. **Eligibility mismatch (`crates/dfdl-sir/src/semantic/arena_eligibility.rs`):** `PhysicalCodecPlan::TextString.trim_kind` stores the justification-resolved direction (`None | Tail | Head | Both` from `props.effective_trim_kind`), whereas `term.framing.text_trim_kind` stores the raw `dfdl:textTrimKind` (`None | PadChar`). Checking `!matches!(trim_kind, None | PadChar)` rejected every `textTrimKind="padChar"` schema (including FakeTDL's `identDescription`), forcing both parse and unparse to fall back to `InfosetDocument`.
2. **Non-fused direct-arena parse mismatch (`crates/dfdl-parser/src/arena.rs`):** `DirectArenaParser::arena_parse_simple_scalar` compared `trim_kind == TextTrimKind::PadChar`, silently disabling trimming for resolved `Tail | Head | Both` variants outside fused sequences.
3. **1-byte steady-state allocation in `W2a` parse (`crates/dfdl-sir/src/semantic/arena_eligibility.rs` & `crates/dfdl-parser/src/arena.rs`):** Calling `decode_single_ascii_pad_byte(" ")` unconditionally fell through to `decode_dfdl_character_entities(" ")`, allocating a 1-byte `String` per field. Fixed by skipping the call when `trim_kind == TextTrimKind::None` and adding zero-alloc fast paths for 1-byte ASCII literals (excluding `%`) and `%SP;`/`%NUL;`/`%HT;`/`%LF;`/`%CR;`.
4. **Test fixture (`crates/dfdl-tests/tests/audit_wave2_parity.rs`):** Added `dfdl:lengthKind="implicit"` to `<xs:element name="r">` in `test_aud_h02_text_trim_and_hex_limit_parity` (overriding `BASE_FMT`'s `lengthKind="explicit"`), asserted `supports_direct_arena_parse()` and `supports_direct_arena_unparse()`, and added `right` (`Head`) and `center` (`Both`) justification trim parity checks.

---

## 2. Before / After Benchmark Results (Release)

| Benchmark | Regressed | Fixed | Committed Baseline (`c546eba`) |
|---|---:|---:|---:|
| `InfosetArena parse (64B Track)` | 1.35 µs | **259 ns** (3.56M o/s) | 258 ns |
| `InfosetArena unparse (64B Track)` | 1.52 µs | **263 ns** (3.51M o/s) | 269 ns |
| `InfosetArena roundtrip (64B Track)` | 2.91 µs | **529 ns** (1.81M o/s) | 518 ns |
| `InfosetArena File parse (192B Multi)` | 5.15 µs | **778 ns** (1.25M o/s) | 778 ns |
| `InfosetArena File unparse (192B Multi)` | 4.74 µs | **711 ns** (1.36M o/s) | 696 ns |
| `InfosetArena File roundtrip (192B Multi)` | 10.35 µs | **1.49 µs** (661K o/s) | 1.48 µs |
| `Portable Validator (64B Track)` | 99 ns | **91 ns** (8.76M o/s) | 124 ns |
| `--qualify` Stage `[5/5]` `W1` | 11 / 18 allocs | **278 ns / 290 ns (0 allocs / 0 B)** | 280 ns / 266 ns (0 / 0) |
| `--qualify` Stage `[5/5]` `W2a` | failed (1 alloc / 1 B after fix #1) | **781 ns / 713 ns (0 allocs / 0 B)** | 771 ns / 697 ns (0 / 0) |
| `--qualify` Stage `[5/5]` `W2b` | — | **632 ns / 546 ns (0 allocs / 0 B)** | 625 ns / 545 ns (0 / 0) |

---

## 3. Domain Review Remarks

- **DFDL 1.0 Conformance & Parity:** All resolved `TextTrimKind` modes (`None`, `Tail`, `Head`, `Both`, `PadChar`) now map identically to `trim_fixed_ascii_slice` across both fused and non-fused direct-arena parsing, and `test_aud_h02_text_trim_and_hex_limit_parity` now enforces direct-arena execution instead of silently passing via fallback.
- **Zero-Allocation Safety:** `decode_single_ascii_pad_byte` guards `raw != "%"` before returning single ASCII literals so malformed bare `%` entities still go through full entity decoding.
- **Rust / `#![no_std]` / Panic Safety:** Clean across `rustfmt`, `clippy -D warnings`, and `--no-default-features`.

---

## 4. Verification Results

- `rustfmt --edition 2021` on all 3 edited files: **PASS**
- `cargo clippy -p dfdl-sir -p dfdl-parser -p dfdl-tests -p dfdl-benchmark --all-targets -- -D warnings`: **PASS** (0 warnings)
- `cargo check --no-default-features -p dfdl-sir -p dfdl-parser`: **PASS**
- `cargo test -p dfdl-tests --test audit_wave2_parity --test differential_backend_parity --test fast_path_differential_parity`: **PASS** (`6/6`, `2/2`, `18/18`)
- `cargo run --release -p dfdl-benchmark`: **PASS**
- `cargo run --release -p dfdl-benchmark -- --qualify`: **PASS** (`0 allocs / 0 B` on `W1`, `W2a`, `W2b`)
