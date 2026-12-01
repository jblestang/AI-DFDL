# Post-Fix Expert Review — Non-JIT Code Tree Hardening & Optimization Audit

- **Timestamp:** `2026-11-30T18:50:48+01:00` (`20261130_185048`)
- **Baseline Audit:** [`reviews/review_code_tree_expert_audit_20261130_074241.md`](file:///Users/jean-baptiste/AI-DFDL/reviews/review_code_tree_expert_audit_20261130_074241.md)
- **Scope:** All non-JIT findings in `dfdl-core`, `dfdl-layers`, `dfdl-regex`, `dfdl-schema`, `dfdl-dump`, and `dfdl-tests`. Per explicit user instruction, no files under `crates/dfdl-jit/` were modified in this pass (any uncommitted diffs inside `crates/dfdl-jit/` predated `07:42:27` from an earlier task and were left untouched).

---

## 1. Summary of Completed Non-JIT Fixes

### P0 — Repository Integrity
1. **Stale duplicate module removed:** Deleted [`crates/dfdl-core/src/kernel/parser/delimiters.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/delimiters.rs) (superseded by [`kernel/parser/delimiters/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/delimiters/mod.rs)). Verified zero duplicate `foo.rs` + `foo/mod.rs` pairs exist anywhere under `crates/`.

### P1 — Correctness, Security & Conformance Hardening
1. **GZIP Layer Hardening ([`crates/dfdl-layers/src/gzip.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-layers/src/gzip.rs)):**
   - Enforced `MAX_GZIP_DECOMPRESSED_BYTES` (64 MiB) decompression cap during raw inflate via heap-allocated `InflateState::new_boxed(DataFormat::Raw)` and `miniz_oxide::inflate::stream::inflate`.
   - Stopped strictly on `MZStatus::StreamEnd`, verified the 8-byte GZIP CRC-32 and ISIZE trailer (`mod 2^32`), and returned the exact `trailer_end` (`consumed`) byte offset so trailing wire bytes after a GZIP member are preserved cleanly (`#![no_std]` compatible).
   - Added 3 unit tests (`test_gzip_roundtrip_and_trailing_bytes_preserved`, `test_gzip_rejects_corrupt_crc_and_isize`, `test_gzip_rejects_decompression_above_limit`).
2. **Proleptic Gregorian BCE Calendar Arithmetic & Clippy Hygiene ([`crates/dfdl-core/src/kernel/parser/calendar/`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/mod.rs)):**
   - Rewrote `is_leap_year`, `days_before_year`, `checked_days_before_year`, `checked_ymd_to_days`, `ymd_to_days`, `days_to_ymd`, `parse_xs_date_time_wall_ms`, and `parse_calendar_with_pattern` in [`parse.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/parse.rs) using `div_euclid`, `rem_euclid`, and checked/saturating integer math.
   - Removed all 5 `#[allow(clippy::arithmetic_side_effects)]` attributes from `calendar/parse.rs` and removed unused `match_month_name` + `#[allow(unused_imports)]` in `calendar/mod.rs`.
   - Added `test_calendar_bce_roundtrip_and_overflow_rejection` in [`tests.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/calendar/tests.rs).
3. **Global Layer Registry Lock Inversion ([`crates/dfdl-core/src/kernel/layer.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/layer.rs)):**
   - Updated `get_global_registry` to copy `default_init` and drop the spin/mutex guard before invoking `init_fn(&mut reg)`, then re-lock via `get_or_insert`.
   - Added `default_init_can_reenter_registry_without_deadlock`.
4. **TDML Runner & Error Matching Hardening ([`crates/dfdl-tests/src/tdml/`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs)):**
   - Added `round_trip` (`roundTrip` / `defaultRoundTrip`) parsing in [`mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/mod.rs) and [`parser.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/parser.rs).
   - Consolidated inline workarounds (`indexLimit`, `predicate_02`, `alignmentPacked7BitASCII_02`) plus `base64GzipLayers1` (`UpstreamDefectKind::NonDeterministicCodecOutput`, since RFC 1951/1952 DEFLATE output from `miniz_oxide` validly differs from JDK `GZIPOutputStream` fixture bytes while round-tripping identically) into the declarative `UPSTREAM_TDML_DEFECTS` table and `allows_unparse_reparse_fallback` helper in [`runner.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/runner.rs).
   - Gated unparser infoset re-parse fallback on `twoPass` / `threePass` (or `NonDeterministicCodecOutput`); rejected unparser test cases missing `<tdml:infoset>`; validated `parse_infoset_xml` errors via `matches_expected_error`. Updated [`tdml/tests.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/tests.rs) (`report.passed == 6`, `report.failed == 8` with `tc_unp_no_infoset` failing).
   - Removed the overly broad `"expected"` substring match in [`error_match.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tdml/error_match.rs).
5. **Root-Cause Fix Discovered During TDML Tightening — Unparser `dfdl:valueLength` Forward-Variable OVC Measurement ([`crates/dfdl-core/src/kernel/unparser/`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs)):**
   - Removing lax re-parse fallback on `onePass` / `none` exposed byte mismatches in `mil-std-2045` (`test_2045_C_msghdr1_unparsed`, `test_2045_C_operator_machine_ind_on_unparsed`, `test_2045_D1_all_fields_x2u`), where `dfdl:valueLength(contents, 'bytes')` measured `contents` while `header_size/value` inside `contents` referenced the yet-unbound forward variable `$ms2045:hdrLen`.
   - Added `measuring_length: bool` and `has_value_independent_bit_width` on `UnparserEngine` ([`unparser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs)) and enabled `unparser.measuring_length = true` in `measure_element_content_bits_with_cache` ([`unparser/element/validation.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/element/validation.rs)) so fixed-width OVC fields emit width-accurate zero placeholders during measurement without writing to `ovc_values`. Added `test_measure_content_bits_with_forward_variable_ovc`. All 33/33 `mil-std-2045` tests now pass with exact bit/byte equality.

### Performance Optimizations (Non-JIT)
1. **Indexed `XsdSchema` Lookups ([`crates/dfdl-schema/src/xsd_ast.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/xsd_ast.rs)):** Added `NameIndex` (`BTreeMap<String, IndexSlot>`) over `named_groups`, `named_complex_types`, `named_simple_types`, `defined_formats`, and `defined_variables` with stale-length linear fallback, `rebuild_indices()` called in [`schema_doc.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs) and `XsdSchema::merge`, and switched hot compiler lookups in `compiler/` to `find_named_*`.
2. **Hot-Path Allocation Elimination (`dfdl-core`):**
   - [`kernel/unparser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs): In `Prefixed` container unparsing, moved `active_delimiters` and `active_variable_map` via `mem::take` / `.take()` with unconditional restoration before `?`, replaced the per-byte `write_bits` loop with `self.writer.write_bytes(&buf)?`, added `eff_encoding_ref`, and added `value_into_string`.
   - [`kernel/unparser/framing.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/framing.rs): Eliminated `format!("{}", val)` allocation on `DfdlValue::String` and borrowed `self.dynamic_overrides.encoding.as_ref().unwrap_or(&props.encoding)`.
   - [`expr/eval/navigation.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs): Short-circuited `eval_ovc_for_path` when `ovc_map.is_empty()` and lazily stripped path namespaces only on exact lookup miss.
   - [`kernel/parser/`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs): Added `DynamicPropOverrides::encoding_or` and `ParserEngine::eff_encoding_ref`, removing redundant `EncodingKind` clones in `element/checks.rs`, `text/`, and `binary.rs`.
3. **Regex VM Lookaround Depth Limit & Scratch Pool ([`crates/dfdl-regex/src/`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/vm.rs)):**
   - Added `MAX_LOOKAROUND_DEPTH = 32` and `MatchError::LookaroundDepthExceeded { limit }` in [`error.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/error.rs).
   - Replaced per-lookaround `VmScratch::for_program` and lookbehind vector allocations with depth-indexed `VmScratchFrame` pool (`split_at_mut`) and reusable `lookbehind_rev` / `lookbehind_starts` buffers in [`vm.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/vm.rs).
   - Added `nested_lookaround_depth_limit_prevents_stack_overflow` test in [`lib.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/lib.rs).
4. **Word-Level `BitReader::refill_bits` ([`crates/dfdl-core/src/io/bitstream.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/io/bitstream.rs)):** Replaced byte-by-byte bit shifting with `u64::from_be_bytes` / `from_le_bytes` and explicit `to_read == 8` handling without shift overflow or clippy suppressions.

### Modularity & Clippy Hygiene
1. **Removed all 12 non-JIT `#[allow(clippy::too_many_arguments)]` attributes:**
   - `dfdl-regex/src/vm.rs` (2): `VmRunEnv`, `LookaroundCall`
   - `dfdl-core/src/kernel/unparser/groups.rs` (2): `SequenceUnparseArgs`
   - `dfdl-core/src/kernel/parser/element/mod.rs` (1): `SeparatorParseContext`
   - `dfdl-core/src/kernel/parser/numbers/mod.rs` (1): `StrictFloatOptions`
   - `dfdl-schema/src/compiler/` (6): `ParseNodeContext`, `AnnotationParseTargets` (`elements.rs`, `groups.rs`, `annotations.rs`); `ElementTypeLowerArgs` (`complex_type.rs`); `ResolvedValidationArgs` + redundant allow removal (`lower/element/validation/`).
   - Verified `rg -n "too_many_arguments|unused_imports" crates/ --glob "!crates/dfdl-jit/**"` yields zero non-test matches.
2. **Monolithic Files Split Cleanly (with deleted source files):**
   - [`crates/dfdl-dump/src/lib.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-dump/src/lib.rs) → extracted tests to [`tests.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-dump/src/tests.rs)
   - `crates/dfdl-core/src/kernel/parser/text.rs` → [`text/{mod.rs, delim_scan.rs, read_payload.rs, parse_scalar.rs, zoned.rs}`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/text/mod.rs)
   - `crates/dfdl-schema/src/compiler/lower/element/validation.rs` → [`validation/{mod.rs, pre_resolution.rs, rep_type_and_facets.rs, repr_checks.rs}`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/mod.rs)
   - `crates/dfdl-core/src/kernel/unparser/tests.rs` → [`unparser/tests/{mod.rs, basics.rs, framing_and_types.rs, suspensions_and_edge_cases.rs}`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/tests/mod.rs)
   - `crates/dfdl-tests/src/tests/sections_a_to_r.rs` → [`sections_a_to_r/{mod.rs, sections_a_to_f.rs, sections_g_to_l.rs, sections_m_to_r.rs}`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tests/sections_a_to_r/mod.rs)

---

## 2. Verification Results (All Run After Final Edit)

| Verification Command | Outcome |
|---|---|
| `cargo clippy --workspace --all-targets -- -D warnings` | Passed (0 warnings, 0 errors) |
| `cargo clippy -p dfdl-core --features std --all-targets -- -D warnings` | Passed (0 warnings, 0 errors) |
| `cargo check -p dfdl-core --no-default-features` | Passed (`#![no_std]` clean) |
| `cargo check -p dfdl-layers --no-default-features` | Passed (`#![no_std]` clean) |
| `cargo test --workspace` | Passed — 758 passed, 0 failed, 3 ignored (`dfdl-core` 320+4 doctests, `dfdl-schema` 125, `dfdl-regex` 18, `dfdl-layers` 5, `dfdl-xml` 9, `dfdl-dump` 9 passed / 2 ignored, `dfdl-benchmark` 16, `dfdl-example` 51, `dfdl-jit` 15, `dfdl-payload-generator` 20, `dfdl-tests` 166 passed / 1 ignored [all 4,336 official TDML tests & 33 `mil-std-2045` tests]) |
| Post-split `-- --list` test counts | Exact match: `dfdl-core --lib` = 320, `dfdl-dump` = 11, `dfdl-tests --lib` = 167 |
| Duplicate `foo.rs` + `foo/mod.rs` check | `DUPLICATES: []` (0 duplicates) |
| `graft build` | Succeeded (`3875 nodes`, `5303 edges`, `262 cards`) |

---

## 3. Domain Review & Residual Notes
- **DFDL Conformance:** Enforcing strict `roundTrip="onePass" | "none"` byte comparison uncovered a genuine unparser forward-variable `dfdl:valueLength` measurement gap that previously passed only due to infoset re-parse fallback. Fixing it via `measuring_length` keeps OVC state unpolluted while measuring exact serialized bit widths.
- **No-std & Panics Safety:** `dfdl-core` and `dfdl-layers` continue compiling under `--no-default-features` with zero `unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, or `arithmetic_side_effects` violations.
- **Left Untouched (`dfdl-jit`):** `crates/dfdl-jit/` files remain untouched in this task (`ls -lT` timestamps predated `07:42:27`). Any JIT-specific audit items remain out of scope per user request.
