# Multi-Domain Review: Pest Grammars, Pre-Compiled Pattern IR, and ISO-8601/TZ/BCP-47 Consolidation

**Date:** 2026-12-09 08:00:03 +0100
**Scope:** Priority 1 (`textNumberPattern`), Tier 1 (DFDL entities, delimiter alternatives, `calendarPattern`), and Tier 2 (ISO-8601 `xs:dateTime`/`xs:date`/`xs:time`, timezone offsets, BCP-47 language tags).

---

## 1. Rust, `#![no_std]`, and Workspace Lint Safety

- **Zero new crate dependencies:** Uses the existing `pest = "2.7"` (`default-features = false`) and `pest_derive` already declared in `crates/dfdl-core/Cargo.toml`.
- **`#![no_std]` + `alloc` compatibility:** Verified directly via `cargo check -p dfdl-core --no-default-features` (exits `0`, zero warnings). All four `.pest` wrappers isolate generated `Rule` enums in private `mod pest_grammar { #![allow(missing_docs)] ... }` blocks so `missing_docs = "warn"` remains enforced on public/crate APIs.
- **Zero-panic / zero-unwrap compliance:** Checked workspace-wide with `cargo clippy --workspace --all-targets -- -D warnings` (exits `0`, zero warnings), enforcing workspace lints (`unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, `unreachable`, `indexing_slicing`, `arithmetic_side_effects`). Checked helpers (`get_checked`, slice/char iterators, saturating/checked arithmetic) are used throughout.
- **No remaining runtime fallbacks in engine paths:** Both `expr/eval/navigation.rs` and `kernel/unparser/element/binary.rs` were updated to invoke `format_calendar_with_compiled_opts` with `CompiledCalendarPattern`, leaving legacy uncompiled convenience wrappers scoped under `#[cfg(test)]`.

---

## 2. DFDL 1.0 Specification Conformance & SDE Parity

| Domain | DFDL Spec Section | Grammar / Module | Key Conformance Details |
| :--- | :--- | :--- | :--- |
| **`textNumberPattern`** | §13.6.1 | `schema/ir/number_pattern.pest`, `schema/ir/number_pattern.rs` | Single-pass PEG tokenization of subpatterns (`;`), escaped quotes (`''`), quoted literals (`'...'`), unclosed-quote detection, and `*<pad_char>` placement (`BeforePrefix`, `AfterPrefix`, `BeforeSuffix`, `AfterSuffix`). Exact existing SDE messages preserved (confirmed by `schema::ir::number_pattern::tests::preserves_exact_sde_messages`). |
| **DFDL Entities & Delimiters** | §6.3.1, §12.3, §23.4 | `expr/properties/dfdl_entities.pest`, `expr/properties/entity_parser.rs` | Unified tokenizer for `%%`, `%,`, `%#rXX;`, `%#x...;`/`%#X...;`, `%#...;`/`%#d...;`, 37 single-char named entities (`lookup_named_single_char_entity`), `%ES;`/`%NL;`/`%WSP;`/`%WSP*;`/`%WSP+;`, and dangling `%` offsets. Consolidates `entities.rs`, `delimiter.rs`, `functions.rs`, and `dfdl-tests/src/tdml/document.rs`. |
| **`calendarPattern`** | §13.11–§13.13 | `schema/ir/calendar_pattern.pest`, `schema/ir/calendar_pattern.rs` | Tokenizes quoted literals, unclosed-quote errors, valid ICU field runs (`G`, `y`, `Y`, `u`, `U`, `Q`, `q`, `M`, `L`, `w`, `W`, `D`, `d`, `F`, `g`, `E`, `e`, `c`, `a`, `b`, `B`, `h`, `H`, `K`, `k`, `m`, `s`, `S`, `A`, `z`, `Z`, `O`, `v`, `V`, `X`, `x`), and rejects invalid letters such as `'r'` per `validate_calendar_pattern` expectations. Precomputes `has_era`, `starts_with_literal_whitespace`, `binary_digit_count`, and `is_numeric_field()`. |
| **ISO-8601 / TZ / BCP-47** | §13.11, §13.13 | `kernel/parser/calendar/calendar_props.pest`, `kernel/parser/calendar/iso.rs` | Compile-time Pest validation (`bcp47_lang`, `xs_date_time` for epoch, `tz_property` + `lookup_iana_zone`) paired with shared zero-allocation runtime parsers (`parse_xsd_date_str`, `parse_xsd_time_str`, `parse_xsd_datetime_str`, `parse_xsd_tz_offset_minutes`, `parse_tz_offset_minutes`) consumed across `calendar/parse.rs`, `calendar/format.rs`, `resolution/calendar.rs`, `expr/eval/functions.rs`, and `unparser/element/validation.rs`. Year `0000` remains disallowed in `is_valid_xs_date_time_epoch` (`allow_year_zero = false`) and permitted for runtime/unparser values (`allow_year_zero = true`). |

---

## 3. Security & DoS Resilience (PEG Ordered-Choice & Backtracking Analysis)

- **Linear-time grammar structure:** None of the four grammars use nested ambiguous quantifiers (no `(a*)*` or overlapping greedy loops). Every repetition wraps disjoint character classes or prefix-guarded tokens.
- **Ordered-choice lookahead fix #1 (`dfdl_entities.pest`):**
  - Appended `~ &";"` to `raw_byte_body`, `hex_body`, and `dec_body` (`"#r" ~ ASCII_HEX_DIGIT{2} ~ &";"`, `("#x" | "#X") ~ ASCII_HEX_DIGIT+ ~ &";"`, `("#d" | "#") ~ ASCII_DIGIT+ ~ &";"`).
  - Prevents malformed entity bodies such as `%#r41Z;`, `%#x12G;`, or `%#12a;` from committing inside `entity_body`, failing `~ ";"`, and emitting spurious `DanglingPercent`; instead they cleanly fall through to `ident_body` (`RawEntityToken::Named`). Verified by `malformed_numeric_bodies_fall_through_to_named`.
- **Ordered-choice lookahead fix #2 (`calendar_props.pest`):**
  - Moved `~ EOI` inside each branch of `tz_property` (`etc_gmt_offset ~ EOI | prefixed_offset ~ EOI | bare_offset ~ EOI | utc_z ~ EOI | iana_name ~ EOI`).
  - Prevents inputs sharing a `"UTC"` or `"GMT"` prefix (where `(tz_sign ~ tz_hm_spec)?` is optional, e.g., `"GMT0"`) from matching `prefixed_offset`, committing, and failing `~ EOI` before trying `iana_name ~ EOI`. Verified by `validates_bcp47_and_timezones`.
- **Runtime input bounds:** `iso.rs` validates strict leap-year/month bounds (`days_in_month`), `24:00:00(.0*)` midnight rollover invariants, and `±14:00` XSD timezone bounds without dynamic heap allocation.

---

## 4. Hot-Path Performance Architecture

- **Compile-once IR in `ResolvedProperties`:**
  - `TextNumberExtras.compiled_number_pattern: Option<CompiledNumberPattern>` compiles `textNumberPattern` once at schema property resolution (`resolution/number_text.rs`), eliminating per-element subpattern splitting, quote stripping, `*<pad_char>` scanning, bound detection, and affix re-quoting during parse (`numbers/mod.rs`, `numbers/zoned.rs`) and unparse (`unparser/element/text.rs`, `unparser/element/validation.rs`).
  - `CalendarProperties.compiled_calendar_pattern: Option<CompiledCalendarPattern>` compiles `calendarPattern` once (`resolution/calendar.rs`), eliminating per-element token scanning in `calendar/parse.rs`, `calendar/format.rs`, `calendar/binary.rs`, `unparser/element/binary.rs`, `unparser/element/text.rs`, and `expr/eval/navigation.rs`.
- **Hybrid Tier 2 split:** Pest runs only during schema/property validation or compile-time checks (`validate_calendar_language_syntax`, `validate_calendar_time_zone`, `is_valid_xs_date_time_epoch`); high-frequency runtime XSD date/time/TZ parsing and XPath timezone offset checks run directly on `&str`/`&[u8]` slices with zero heap allocation.

---

## 5. Verification Summary

All final checks passed after the last edit:

- `cargo check -p dfdl-core --no-default-features` — **passed** (0 errors, 0 warnings).
- `cargo clippy --workspace --all-targets -- -D warnings` — **passed** (0 warnings across all 10 workspace crates).
- `cargo test --workspace --exclude dfdl-tests` — **passed** (`dfdl-core`: 496 unit + 4 doc-tests; `dfdl-schema`: 188; `dfdl-example`: 6 unit + 7 integration + 29 `test_adexp` + 9 `test_stanag5602_simple`; `dfdl-payload-generator`: 20 integration; `dfdl-regex`: 18; `dfdl-benchmark`: 16; `dfdl-jit`: 15 unit + 1 `test_dump_assembly` + 2 `test_faketdl_comparison`; `dfdl-dump`: 11 passed, 2 pre-existing `#[ignore]` benchmarks; `dfdl-layers`: 10; `dfdl-xml`: 9).
- `cargo test --release -p dfdl-tests` — **passed** (**185 passed, 0 failed, 2 pre-existing `#[ignore]`**: `test_dfdlschema_gps_sps` and `test_dfdlschema_pcap2`), including `test_apache_daffodil_official_tdml_suite`, `test_dfdlschema_jpeg`, `test_dfdlschema_pcap`, and `test_dfdlschema_png`.

---

## 6. Minor Follow-Up Opportunities (Non-Blocking)

- `crates/dfdl-core/src/kernel/parser/checks.rs` (`PrefixLengthDescriptor`) and `crates/dfdl-core/src/kernel/unparser/framing.rs` still invoke uncompiled `normalize_text_number_with_opts` / `format_text_number` helpers (via `CompiledNumberPattern::parse_lenient`); storing an `Option<CompiledNumberPattern>` on `PrefixLengthDescriptor` in a future refactor would remove that remaining fallback.
