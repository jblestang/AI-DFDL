# Review — Audit Resolution (`AUD-01/02/04`, `HIR-01..06`, `DC-01..07`) & Generic BCD `CalendarPlan`

- **Timestamp:** `2026-12-16 23:01:24 +01:00`
- **Base Commit:** `afdce0f` (`chore/remove-unused-crates`)
- **Reviewer Scope:** Schema compiler diagnostics, HIR/SIR type ownership, runtime expression precompilation, engine `current_term_id` decoupling, generic `CalendarPlan` / `BcdNumericLayout`, `#![no_std] + alloc`, DFDL conformance, and latency/allocation verification.

---

## 1. Summary of Implemented Changes

| Item | Change | Primary Files |
|---|---|---|
| **AUD-01 / AUD-02 / AUD-04** | Cloned `pre_warnings` before `SchemaBuilder::build()` in `build_with_path_validation`; wrapped `validate_query_style_paths` loop so accumulated `path_warnings` flush unconditionally before returning `Err`; added `test_aud01_build_with_path_validation_preserves_warnings_on_build_error` and `test_aud02_validate_query_style_paths_preserves_warnings_on_error`. | `crates/dfdl-core/src/schema/builder.rs`, `crates/dfdl-core/src/schema/ir/path_validation.rs`, `crates/dfdl-core/src/schema/ir/tests.rs` |
| **HIR-04 (DC-05) & HIR-06 (DC-07)** | Moved `NodeId`, all 31 pure DFDL/escape enums, and `DfdlProp<T>` / `DfdlPropExpr` physically into `crates/dfdl-core/src/schema/types.rs` (zero dependency on `schema::ir`); re-exported from `schema/ir/{enums,escape,properties}.rs`; removed `pub use ir::ResolvedProperties;` from `schema/mod.rs` and updated `crates/dfdl-benchmark/src/workloads.rs` to import from `dfdl_core::schema::ir::ResolvedProperties`. | `crates/dfdl-core/src/schema/types.rs`, `crates/dfdl-core/src/schema/mod.rs`, `crates/dfdl-core/src/schema/ir/{enums,escape,properties}.rs`, `crates/dfdl-benchmark/src/workloads.rs` |
| **DC-03** | Stored precompiled `escape_character_ast` and `escape_escape_character_ast` directly on `CompiledEscapeScheme` (with manual `PartialEq`/`Eq`/`Hash` over non-AST fields), exposed `ChoiceDispatchKey` / `EscapeCharacter` / `EscapeEscapeCharacter` in `ResolvedProperties::lookup_dfdl_property_ast`, and consumed precompiled ASTs in both `ParserEngine::eval_escape_char_prop_at` and `UnparserEngine::eval_escape_char_prop`; added `test_dc03_escape_scheme_and_dispatch_key_precompiled_asts`. | `crates/dfdl-core/src/schema/ir/escape.rs`, `crates/dfdl-core/src/expr/properties/resolution/text.rs`, `crates/dfdl-core/src/schema/ir/properties.rs`, `crates/dfdl-core/src/kernel/parser/text/escape.rs`, `crates/dfdl-core/src/kernel/unparser/{framing.rs,mod.rs}`, `crates/dfdl-core/src/expr/eval/functions/dfdl.rs` |
| **HIR-03 (DC-01)** | Eliminated redundant HIR reads where SIR plans exist in scope: `term_namespaces`, `term.statements.has_new_variable_instances` / `has_set_variables` guards, `framing.empty_value_delimiter_policy`, `framing.length_kind`, `seq.separator_policy`, `measure.rs` framing/statement reads, and dropped unused `root_props` in `unparse_document_with_diagnostics`. | `crates/dfdl-core/src/kernel/unparser/{mod.rs,measure.rs,groups/emptiness.rs}`, `crates/dfdl-core/src/kernel/parser/{mod.rs,groups/sequence.rs}` |
| **HIR-02 (DC-02) & HIR-05 (DC-06, DC-09)** | Replaced `current_props: Option<&ResolvedProperties>` across `ParserEngine` and `UnparserEngine` with `current_term_id: Option<NodeId>`; switched `ParserEngine::with_expr_context` to `term_id: Option<NodeId>`; added `ExprContext::current_term_id` / `with_current_term` and gated `ExprContext::current_props` behind `#[cfg(test)]`; deferred `term_props` until after fused fixed-binary sequence execution returns `Ok(false)` on eligible sequences. | `crates/dfdl-core/src/expr/eval/{context.rs,functions/dfdl.rs,navigation.rs}`, `crates/dfdl-core/src/kernel/parser/**`, `crates/dfdl-core/src/kernel/unparser/**` |
| **HIR-01 (DC-04)** | Replaced ad-hoc `BcdTimeFastPattern` and `hhmmss`-only helpers with pooled `CalendarPlan` (`CalendarPlanId(u16)`) and generic `BcdNumericLayout` (`Copy`, arbitrary `yyyy`/`uuuu`/`yy`/`MM`/`dd`/`HH`/`hh`/`mm`/`ss` permutations matching explicit byte width) plus shared `decode_bcd_layout` / `encode_bcd_layout`; migrated `value_length.rs` encoding/truncation/utf16Width reads and `ordered.rs` separator fallback off `cold_format_props`; updated `test_sir_bcd_numeric_layout_lowering_and_roundtrip`. | `crates/dfdl-core/src/schema/semantic/calendar.rs`, `crates/dfdl-core/src/schema/semantic/{mod.rs,lowering.rs,sequence.rs,tests.rs}`, `crates/dfdl-core/src/kernel/shared/binary_scalar.rs`, `crates/dfdl-core/src/kernel/parser/groups/sequence.rs`, `crates/dfdl-core/src/kernel/unparser/groups/ordered.rs`, `crates/dfdl-core/src/expr/eval/value_length.rs` |

---

## 2. Domain Expertise Review

1. **Architecture & Boundary Discipline (`HIR-01..06`):**
   - `ParserEngine`, `UnparserEngine`, and non-test `ExprContext` hold zero long-lived `&ResolvedProperties` pointers (`current_props` = 0 production hits across the codebase).
   - `cold_format_props` calls inside `crates/dfdl-core/src/` dropped from **52 hits / 41 symbols (16 files)** at `afdce0f` (and **31 / 22 / 12** after the initial `cold_props` pass) down to **30 hits / 20 symbols across 10 files**, concentrated cleanly on cold formatting details (complex delimiters, text number/zoned/packed codecs, complex OVC/valueLength measurements, dynamic overrides).
   - `crates/dfdl-core/src/schema/types.rs` owns all shared pure enums, `NodeId`, and `DfdlProp<T>` cleanly with zero imports from `schema::ir`.

2. **DFDL Conformance & BCD Safety (`BcdNumericLayout`):**
   - `BcdNumericLayout::try_compile` validates component uniqueness, exact byte-aligned nibble sum (`byte_len <= 8`), completeness matching the XSD type (`Time` = H+M+S, `Date` = Y+M+D, `DateTime` = Y+M+D+H+M+S), `"en"` language, and `""`/`"UTC"` timezone.
   - `decode_bcd_layout` rejects non-BCD nibbles (`> 9`), year `0000`, `Hour12 == 0` or `> 12`, Gregorian month/day out-of-range (including leap-year Feb 29), and applies exact DFDL `calendarCenturyStart` rollover (`yy < century_start => 2000 + yy`, matching `calendar/parse.rs`).
   - `encode_bcd_layout` rejects non-canonical inputs (`24:00:00`, explicit TZ suffixes, fractional seconds, negative years) so general calendar handling runs untouched.

3. **No-Std & Embedded Targets:**
   - All new types (`CalendarPlan`, `BcdNumericLayout`, `BcdFieldSlot`) use `alloc` only, checked arithmetic (`checked_add`, `checked_mul`, `saturating_*`), zero panics or unsafe blocks, and verified cleanly on `thumbv7m-none-eabi` (`--no-default-features`).

---

## 3. Verification Results (All Run After Final Edit)

- `cargo clippy --workspace --all-targets -- -D warnings` → **0 errors, 0 warnings**
- `cargo check --no-default-features -p dfdl-core` → **0 errors, 0 warnings**
- `cargo check --no-default-features --target thumbv7m-none-eabi -p dfdl-core -p dfdl-schema -p dfdl-xml -p dfdl-regex -p dfdl-layers` → **0 errors**
- `cargo test --release -p dfdl-core --lib` → **563 passed, 0 failed**
- `cargo test --release -p dfdl-core --tests` → **all 9 integration test binaries passed, 0 failed**
- `cargo test --release -p dfdl-tests tests::tdml_core::test_apache_daffodil_official_tdml_suite -- --exact --nocapture` → **4,619 passed / 68 xfailed / 0 failed**
- Benchmarks (isolated release):
  - `BENCH_ITERS=10000 ./target/release/dfdl-benchmark`:
    - FakeTDL 64B Parse: **1.24 µs** (`732.8k o/s`), Unparse: **676 ns** (`1.41M o/s`), Roundtrip: **2.05 µs**
    - FakeTDL 192B Multi Parse: **6.67 µs**, Unparse: **4.34 µs**, Roundtrip: **11.98 µs**
    - Portable Validator (64B): **90 ns** (`8.77M o/s`)
  - `./target/release/dfdl-benchmark --qualify`:
    - W1 64B (`[3/4]`): Parse **1.22 µs**, Unparse **623 ns** (`[4/4]` Fused: **1.13 µs** parse / **595 ns** unparse, **3.02x / 4.36x**)
    - W2b uint32×64 (`[3/4]`): Parse **1.24 µs**, Unparse **652 ns** (`[4/4]` **6.37x / 7.53x**)
    - W3 CSV (`[3/4]`): Parse **6.53 µs**, Unparse **4.02 µs**
    - W4 Dynamic Expr (`[3/4]`): Parse **7.88 µs**, Unparse **6.24 µs**
    - `SemanticSchema` size: `360 B`, `SemanticTerm` size: `920 B`, `ResolvedProperties` size: `1,008 B`.
- `graft build`: rebuilt cleanly (**403 indexed files**).
