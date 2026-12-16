# Domain Review — CSV / Delimited Text Parse Optimization (`2026-12-16 06:53:31`)

## Scope Reviewed
1. **Standard entity & `%NL;` compilation fast paths** — [`entity_parser.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/entity_parser.rs#L280-L303), [`delimiter.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/delimiter.rs#L189-L220)
2. **Zero-checkpoint `%NL;` probe & `match_own_terminator` guard** — [`scanning.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/delimiters/scanning.rs)
3. **Mirrored in-scope terminator deduplication & shared `Arc<CompiledDelimiter>`** — [`enums.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/enums.rs#L131-L166), [`parser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L727-L767), sequence/choice/group_ref/occurrence callers, [`delim_scan.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/delim_scan.rs)
4. **Compiled-delimiter ASCII stop-table chunk scan (`read_byte_delimited_plain`)** — [`delim_scan.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/delim_scan.rs), [`read_payload.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs)
5. **UTF-8 payload buffer reuse & base-10 ASCII integer fast path** — [`read_payload.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/read_payload.rs), [`parse_scalar.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/parse_scalar.rs#L1276-L1365)

---

## Domain Checks

### 1. DFDL 1.0 Conformance & Delimiter Semantics (§6.3.1, §12.2, §12.3, §13.6)
- **`%NL;` semantics (`peek_nl_bits_fast`):** Matches DFDL §6.3.1.2 Table 2 across UTF-8 (`\r\n`, `\n`, `\r`, `U+0085` `0xC2 0x85`, `U+2028` `0xE2 0x80 0xA8`, explicitly excluding `U+2029`), ASCII/CP1252 (`\r\n`, `\n`, `\r`), and ISO-8859-1/ISO-8859-13 (`\r\n`, `\n`, `\r`, `0x85`). Respects chunk boundaries cleanly via `slice.len() >= N || rem <= N - 1` before returning a definite mismatch so streaming readers never mis-classify split CRLF or multi-byte newlines.
- **UTF-8 character framing (`build_compiled_stop_table` / `read_byte_delimited_plain`):** Rejects marking UTF-8 continuation bytes (`0x80..=0xBF`) when `is_utf8_payload == true`, so valid multi-byte characters cannot be split mid-codepoint. When a leading stop byte (`0xC2`, `0xE2`) is not followed by an active delimiter (e.g. `©` `0xC2 0xA9`, `—` `0xE2 0x80 0x94`), fallback consumes one complete character unit via `read_one_delimited_char_unit`.
- **Enclosing terminator precedence (`mirrored_in_delimiters`):** Only combined `in_scope_delimiters.chain(in_scope_terminators)` probes filter out `d.mirrored_in_delimiters`. Independent terminator checks (`find_longer_enclosing_terminator`, `peek_any_in_scope_terminator`, `collect_escape_delimiters`, `can_omit_document_final_terminator`) inspect `in_scope_terminators` unfiltered, preserving DFDL §12.2/§12.3.2 longest-match preemption and escape-scheme behavior.
- **Numeric parsing & `normalized_storage` (`decode_text_numeric`):** ASCII base-10 integer fast path is gated on `uses_standard_base10_number && pattern_opt.is_none() && props.text_standard_zero_rep().is_none_or(str::is_empty)` and exact `[0-9]+` (or `-[0-9]+` for signed). Overflow, out-of-range, signedness errors, and non-trivial formats fall back unchanged to the full error-reporting path. Verified via grep that `normalized_storage` is never read by `Int`/`Long`/`Short`/`Byte`/`Float`/`Double`.

### 2. Embedded / `#![no_std]` & Lint Compliance
- Zero `std` dependencies introduced (`alloc::sync::Arc` already supported via target configuration; `thumbv7m-none-eabi` compiles cleanly).
- Zero unchecked indexing or panicking operations introduced (`-D clippy::indexing-slicing`, `-D clippy::unwrap-used`, `-D clippy::arithmetic-side-effects` enforced workspace-wide).

### 3. Verification Results (Post-Final Edit)
| Check | Outcome | Notes |
| --- | --- | --- |
| `cargo clippy --workspace --all-targets -- -D warnings` | Passed (0 warnings) | Covers all 9 workspace crates + tests |
| `cargo check -p dfdl-core --no-default-features` | Passed | Host `#![no_std]` + `alloc` |
| `cargo check -p dfdl-core --no-default-features --target thumbv7m-none-eabi` | Passed | Cortex-M3 embedded target |
| `cargo test --workspace --exclude dfdl-tests` | Passed | Incl. `dfdl-core` (547), `dfdl-schema` (193 + 7 diff), `dfdl-benchmark` (19), `dfdl-xml` (11), 4 doctests |
| `cargo test -p dfdl-tests --release -- --nocapture` | Passed (194 passed, 2 ignored) | Official Apache Daffodil TDML: **4,619 passed / 68 xfailed / 0 failed** |
| `./target/release/dfdl-benchmark --qualify` | Passed | **W3 Parse:** `23.77 µs` → **`8.03 µs`** (`8.14 µs` [3/4]), **`171` → `52` allocs**, **`17,851 B` → `4,045 B`** |

### 4. Residual Follow-up Observations (Non-blocking)
- `W3 Parse` (`8.03 µs`) and `W3 Unparse` (`5.57–6.15 µs`) are now within ~`1.3–1.4×` of each other (`52` vs `130` allocs). Remaining W3 parse time is primarily generic element/occurrence/property-resolution dispatch across 20 elements plus `InfosetNode` string allocations.
