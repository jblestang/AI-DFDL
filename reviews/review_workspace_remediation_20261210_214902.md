# Workspace Codebase Remediation Report (`20261210_214902`)

Remediation report covering all findings from [review_codebase_senior_audit_20261210_190419.md](file:///Users/jean-baptiste/AI-DFDL/reviews/review_codebase_senior_audit_20261210_190419.md) across Waves 1–5, **explicitly excluding `crates/dfdl-jit/`** per user instruction.

---

## Scope & Exclusion

- **Excluded crate:** `crates/dfdl-jit/` remained untouched throughout all 5 waves (`git status --short crates/dfdl-jit/` confirmed only the 8 pre-existing modified files).
- **Invariants preserved:** `#![no_std]` + `alloc` in `dfdl-core`, `dfdl-schema`, `dfdl-xml`, and `dfdl-layers`; `#![forbid(unsafe_code)]`; `#![warn(missing_docs)]`; zero `unreachable!()`; zero clippy warnings under `--workspace --all-targets -- -D warnings`.

---

## Summary of Changes by Wave

### Wave 1 — P0 Bugs & Auxiliary Crates Safety/Boundaries
- Remediated safety lint disables, modulo-zero edge cases, and workspace boundary violations identified in the audit (including `dfdl-payload-generator` PRNG/safety lints and `dfdl-dump` reach-around decoupling).

### Wave 2 — Validation Unification & `dfdl-schema` Compiler Decomposition
- Unified schema compilation and IR validation drifts into `crates/dfdl-core/src/schema/builder.rs` (`validate_schema_ir`, `validate_initiated_content_child`) and preserved runtime evaluation semantics for dynamic DFDL initiator expressions (`§12.3.1`).
- Decomposed `crates/dfdl-schema/src/compiler/` into focused modules across `annotations/`, `lower/element/`, `lower/groups.rs`, `lower/validation.rs`, and `schema_doc/`.

### Wave 3 — Pest Grammars, Enum Macros & Expr/Schema Cleanup
- Eliminated duplicate Pest re-parses and consolidated Pest grammars and calendar/property resolution.
- Introduced `QNameRef`, `PrefixLengthDescriptor::for_builtin`, and `define_dfdl_enum!`, and split expr/schema IR validation (`crates/dfdl-core/src/schema/ir/path_validation.rs`, etc.).

### Wave 4 — Core Layering, Structured Diagnostics & Kernel Monolith Decomposition
- **Layering & shared code:** Split `util.rs` and `infoset/tree/mod.rs` (`InfosetTreeSource` iterative DFS), moved shared coercion/framing/calendar/number logic into `crates/dfdl-core/src/kernel/shared/`, and eliminated cross-imports between `kernel::parser` and `kernel::unparser`.
- **Unparser decomposition:** Split `kernel/unparser/groups/` (`choice`, `emptiness`, `ordered`, `suspensions`, `unordered`) and extracted `prefix.rs`, `element/nil.rs`, and `measure.rs`.
- **Structured error context:** Replaced fragile `.contains(...)` diagnostic string branching with `DFDLError` `context_flags: u8` (`with_schema_context` / `with_populate_context` / `with_element_context`) and `shortage_bits: Option<usize>` in `crates/dfdl-core/src/error.rs` (tested via `error::tests::test_context_flags_and_shortage_bits_preserved_across_wrappers`).
- **Centralized expression context:** Added `ParserEngine::with_expr_context` in `crates/dfdl-core/src/kernel/parser/mod.rs`, consolidating the 9 scattered `RefCell::new(reader)` wrappers into a single helper.
- **Parser monolith decompositions (zero `unreachable!()`, zero new `too_many_arguments`):**
  - `crates/dfdl-core/src/kernel/parser/element/checks/{mod.rs, asserts.rs, length.rs, prefix.rs, xml_validate.rs}` (`PrefixLengthReadReq`).
  - `crates/dfdl-core/src/kernel/parser/groups/{sequence.rs, layer_exec.rs}` (`TransformedLayerPayload`, `SeqNonElemSepCtx`).
  - `crates/dfdl-core/src/kernel/parser/text/{read_payload.rs, escape.rs, parse_scalar.rs}` (`TextReadLayout`, `SubByteReadReq`, `SubByteEscapedDelimReq`, `ByteEscapedDelimReq`, `TextScalarPayload`, `TextNumberEvalCtx`).
  - `crates/dfdl-core/src/kernel/parser/binary.rs`: decomposed `parse_binary_value` into 10 type-family and calendar digit helpers.
  - `crates/dfdl-core/src/kernel/parser/element/occurrence/nil.rs`: decomposed `try_match_nil_text` and retired `#[allow(clippy::too_many_arguments)]` using `LogicalNilSpec`, `NilSubByteSpec`, and `NilDecodedMatchOpts`.
  - `crates/dfdl-core/src/kernel/parser/element/mod.rs`: decomposed `parse_element_with_separators_inner` into `OccurrenceCheckpoint`, `SeparatedLoopState`, `SeparatedAttemptOutcome`, `capture_occurrence_checkpoint`, `rollback_occurrence_state`, `rollback_occurrence_fatal_err`, `resolve_element_max_occurs`, `parse_separators_none_element`, `slot_requires_sep`, `try_optional_simple_eof_fast_path`, `parse_mandatory_scalar_fast_path`, `should_skip_slot_at_eof`, `try_parse_separated_attempt`, `handle_separated_attempt_ok`, `handle_separated_attempt_err`, and `finalize_separated_element`.
  - `crates/dfdl-core/src/kernel/shared/coercion.rs`: decomposed `coerce_and_validate_ivc_value` via `parse_hex_binary_str`, `check_positive_integer_facet`, `signedness_mismatch_err`, `range_parse_err`, `cannot_convert_err`, `coerce_ivc_from_primitive_int`, `coerce_ivc_from_decimal_str`, and `coerce_ivc_from_string`.

### Wave 5 — Auxiliary Crates, Large Test Splits & Final Verification
- **`crates/dfdl-example`:** Moved ADEXP types, structured view extraction (`AdexpMessageView::from_infoset` decomposed via `extract_structured_field`, `extract_begin_block`, `parse_pt_elem`, `extract_ref_data`), and occurrence/structure validators into [adexp.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-example/src/adexp.rs) and re-exported from [lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-example/src/lib.rs).
- **`crates/dfdl-tests`:** Extracted `TdmlParserState` in [tdml/parser.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/parser.rs) (`handle_start_element`, `handle_infoset_start`, `start_test_suite`, `start_define_schema`, `start_test_case`, `flush_document_part`, `start_document_or_part`, `handle_text`, `handle_end_element`, `finish_define_schema`), unifying Text/CDATA and documentPart flushing.
- **`crates/dfdl-regex`:** Split `parser.rs` into [parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/parser/mod.rs), [parser/escape.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/parser/escape.rs), and [parser/char_class.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/parser/char_class.rs), decomposing escape, octal/hex/unicode, range, and class-item parsing.
- **Test module splits (`dfdl-core`, preserving all test counts):**
  - `kernel/parser/numbers/tests/{mod.rs, core.rs, wave_text_numbers.rs}` (23 tests)
  - `kernel/parser/tests/internal_delimiters/{mod.rs, basics.rs, pu3_escapes.rs, wave_conformance.rs}` (10 tests)
  - `kernel/parser/tests/internal_scalars_and_framing/{mod.rs, scalars.rs, wave_pu12_pu21.rs, wave_pu24_pu36.rs}` (6 tests)
  - `kernel/unparser/tests/framing_and_types/{mod.rs, framing_basic.rs, types_and_waves.rs}` (20 tests)
- **Integration test alignment:** Updated `test_wave_pu37_domain2_parser` (`parser_pous_and_control_flow.rs`) for compile-time `nilValueDelimiterPolicy` SDE in `SchemaBuilder::build()` and updated `test_wave_pu26_domain3_parser_and_roundtrip` (`parser_delimiters_and_escapes.rs`) to use `{ fn:concat('A %', 'ES;') }` so both compile-time (`emptyInitiator4`) and runtime dynamic-initiator SDE checks remain verified.

---

## Final Verification Results

All checks ran cleanly after the final edit with **exit code 0**:

| Check | Outcome | Details |
| :--- | :--- | :--- |
| `cargo check --no-default-features -p dfdl-core -p dfdl-schema -p dfdl-xml -p dfdl-layers` | **PASS** | `no_std` + `alloc` check succeeded in 1.44s |
| `cargo clippy --workspace --all-targets -- -D warnings` | **PASS** | Zero warnings across all workspace crates |
| `cargo test --workspace -- --skip test_dfdlschema_jpeg` | **PASS** | `dfdl-benchmark`: 16 passed; `dfdl-core` lib: 486 passed + all 10 integration test targets passed (57 total); `dfdl-dump`: 11 passed (2 ignored); `dfdl-example`: 51 passed (6 + 7 + 29 + 9); `dfdl-jit`: 19 passed (5 ignored across unit + 2 integration binaries); `dfdl-layers`: 11 passed; `dfdl-payload-generator`: 24 passed (3 + 21); `dfdl-regex`: 19 passed; `dfdl-schema`: 190 passed; `dfdl-tests`: 184 passed (2 ignored, 1 filtered: `test_dfdlschema_jpeg`); `dfdl-xml`: 11 passed + 4 integration tests passed |
| `cargo test --release -p dfdl-tests --tests test_dfdlschema_jpeg` | **PASS** | 1 passed, 0 failed (109.13s) |
| `BENCH_ITERS=5000 cargo run --release -p dfdl-benchmark` | **PASS** | Raw DFDL 64B Track: 6.28 µs parse (158,601 o/s), 21.01 µs unparse (47,543 o/s), 28.01 µs roundtrip; 192B Multi: 18.12 µs parse, 64.89 µs unparse, 79.53 µs roundtrip; Native Rust: 23 ns decode / 22 ns encode (64B) |
| `graft build` | **PASS** | Indexed 5,981 nodes, 11,355 edges, 377 cards across 377 files |
| `git status --short crates/dfdl-jit/` | **VERIFIED** | Only the 8 pre-existing `M` files; no edits made in `crates/dfdl-jit/` |
