# Wave 2 Remediation & Domain Code Review (`AUD-04`–`AUD-12`)

- **Timestamp:** `20261222_195931`
- **Repository:** `/Users/jean-baptiste/AI-DFDL`
- **Branch / HEAD:** `chore/remove-unused-crates` (`af7a5dba7db54a1b9298641b097802d50af34972`, dirty working tree — no `git add`/`git commit` performed)
- **Scope:** Wave 2 findings `AUD-04`–`AUD-12` (following completed Wave 1 `AUD-01`–`AUD-03`)
- **Next Gate:** Wave 3 (`AUD-13`–`AUD-20`) paused pending user go-ahead.

---

## 1. Findings Resolved in Wave 2

| Finding | Summary of Changes | Key Files |
| :--- | :--- | :--- |
| **`AUD-04`** | Enforced `StrictDfdl10` required properties (`bitOrder` on complex elements/sequences/choices, `binaryNumberCheckPolicy` on packed/BCD calendars, encoding properties on `repType` elements with initiators, `useNilForDefault` on `element ref` to nillable global elements with defaults). Implemented `disallow_extensions = true` XML scan (`check_disallowed_extensions_xml`) shared across root compilation and `<xs:include>`/`<xs:import>`, rejecting `dfdlx:*`/`daf:*` elements/attrs, `<dfdl:property name="dfdlx:...">`, unprefixed Daffodil extension attributes (excl. normative `emptyElementParsePolicy`), and `dfdlx:*`/`daf:*` XPath function calls (`find_disallowed_ext_fn_call`). | `dfdl-schema/src/compiler.rs`, `schema_doc/imports.rs`, `lower/validation.rs`, `lower/element/validation/required_props.rs`, `tests/wave2_conformance.rs` |
| **`AUD-05`** | Fixed `Delimiters` tail escaping (`escapeCharacter` inside multi-char delimiter tail emits `eec + ec`, or returns `Unparse` error when `eec` is `None`). Fixed `EscapeBlock` trailing `eec` run doubling when `block_end.starts_with(esc_prefix)` and `block_end != esc_prefix`. Added `encode_into_with_utf16_width` and switched offset-aware decoders in `checks/{length,asserts}.rs`. Restored GFD.240 §13.2.1 pad-trim-before-escape semantics in `unescape_escape_character_text` (see §2 below). | `dfdl-sir/src/common/escape.rs`, `dfdl-encodings/src/encoding_impl.rs`, `dfdl-parser/src/text/escape.rs`, `dfdl-parser/src/element/checks/{length,asserts}.rs` |
| **`AUD-06`** | Enforced `encoding_error_policy_error` on both sub-byte and byte paths of `parse_binary_string`, fixed UTF-16/UCS-2/UTF-32 `LengthUnits::Characters` sizing, and decoded via `decode_text_bytes_with_utf16_width`. Extended `validate_end_of_parent_element` with a cycle-guarded ancestor worklist across nested `Sequence`/`Choice`/`GroupRef` wrappers. | `dfdl-parser/src/binary.rs`, `dfdl-hir/src/ir/validation.rs`, `dfdl-parser/src/tests/binary_comprehensive.rs` |
| **`AUD-07`** | Switched discriminated PoU failure rollbacks to `RollbackMode::FatalPreserveDiagnostics` so `max_backtrack_bytes` cannot mask the underlying `Parse` error; removed dead `RollbackMode::FullResetBitOrder`. Changed `prefixIncludesPrefixLength="yes"` runtime underflow (`len < prefix_units`) in `adjust_prefix_includes_length` to `DFDLErrorKind::Parse` per GFD.240 §12.3.4 Table 20 so enclosing PoUs can backtrack (see §2 below). | `dfdl-parser/src/groups/choice.rs`, `element/mod.rs`, `element/unordered.rs`, `checkpoint.rs`, `element/checks/prefix.rs`, `tests/basics_and_choices.rs` |
| **`AUD-08`** | Narrowed `is_dfdl_predefined_var` to GFD.240 §7.7.1's 4 normative variables (`encoding`, `byteOrder`, `binaryFloatRep`, `outputNewLine`). Added predicate recursion (`predicate_expr`) in `check_expr_vars` and `collect_expr_vars`. Passed `&var_def.namespaces` into `resolve_var_index`. Rejected misplaced DFDL annotations inside named `<xs:complexType><xs:annotation>` while keeping `<xs:documentation>` legal. Verified and retained `st_chain.iter().rev()` per GFD.240 §8.1.4 Rule 5 (see §2 below). | `dfdl-schema/src/compiler/lower/validation.rs`, `lower/mod.rs`, `schema_doc/types.rs`, `lower/element/type_resolution.rs`, `tests/wave2_conformance.rs` |
| **`AUD-09`** | Skipped `AsciiBitmap` prefilter for `k`/`K`/`s`/`S` under `(?i)` to preserve Unicode case-folding. Mapped out-of-range years (`<1900` / `>2100`) to leap/non-leap representative years (`1904`/`1901`, `2096`/`2099`) when `!observe_dst`. | `dfdl-regex/src/compiler.rs`, `dfdl-regex/src/lib.rs`, `dfdl-kernel/src/shared/calendar/tz.rs` |
| **`AUD-10`** | Added `DEFAULT_PEST_CALL_LIMIT = 100_000` + atomic once-guarded `init_pest_call_limit()` replacing 12 direct `pest::set_call_limit` calls across 6 files (removing 11 unused constants). Added `DEFAULT_REFERENCE_YEAR = 2026` making `current_utc_year()` deterministically `const fn -> 2026`, and exposed `parse_into_arena_with_reference_year`. | `dfdl-core/src/util.rs`, `expr/parser.rs`, `entity_parser.rs`, `dfdl-sir/src/common/{calendar_props,calendar_pattern}.rs`, `number_pattern/{mod,diagnostics}.rs`, `dfdl-kernel/src/shared/calendar/mod.rs`, `dfdl-parser/src/{arena,lib}.rs` |
| **`AUD-11` & `AUD-12`** | Updated CI workflow (skip debug JPEG, add TDML helpers and release JPEG steps). Tightened `error_match.rs` Tier 0a (`exp_trim.is_empty()`) to reject `ImplementationLimit`/`InternalInvariant`. Updated `PANIC_SAFETY.md` (16 core crates + honest qualification of 82 third-party `cargo vet` exemptions), `ARCHITECTURE.md`, `CONFORMANCE.md`, `DEPENDENCY_AUDIT.md`, `UPSTREAM_TDML_DEFECTS.md`, and stale comments in `compiler.rs` & `dfdl-jit/src/layout.rs`. | `.github/workflows/ci.yml`, `dfdl-tests/src/tdml/error_match.rs`, `PANIC_SAFETY.md`, `ARCHITECTURE.md`, `CONFORMANCE.md`, `DEPENDENCY_AUDIT.md`, `crates/dfdl-tests/UPSTREAM_TDML_DEFECTS.md`, `dfdl-jit/src/layout.rs` |

---

## 2. Normative Verifications Against `GFD.240.pdf`

Three TDML failures surfaced immediately after initial Wave 2 edits and were resolved strictly against `GFD.240.pdf`:

1. **`long_chain_06` (audit sub-point disproven — GFD.240 §8.1.4 Rule 5, p. 56):**
   - When combining containing-schema `<dfdl:format>` *default* properties across an `xs:simpleType` restriction reference chain, the specification explicitly states: *"the latter overriding the former (that is, inner wins)"*.
   - Restored `st_chain.iter().rev()` in `type_resolution.rs:886-895` with updated citation comments and a multi-schema unit test (`test_aud08_simple_type_chain_inner_schema_default_wins`).
2. **`padding_escape` (audit sub-point disproven — GFD.240 §13.2.1, p. 110):**
   - The specification explicitly states: *"On parsing, the escape scheme is applied after pad characters are trimmed and on unparsing before pad characters are added. A pad character is not escaped by an escape character. When parsing, pad characters are trimmed without reference to an escape scheme."*
   - Restored trim-first, unescape-second in `crates/dfdl-parser/src/text/escape.rs`, corrected the 2-line comment above `let mut s = raw;`, and added `test_aud05_pad_trimmed_before_escape_scheme`.
3. **`pl_check_prefix_facets_before_use5` (upstream Daffodil error-class divergence — GFD.240 §12.3.4 Table 20, p. 99):**
   - Negative runtime prefix length (`0 - 1 = -1`) is a **Processing Error** (`DFDLErrorKind::Parse`), enabling enclosing Points of Uncertainty to backtrack. Daffodil's `PrefixedTests.tdml` asserts its implementation-specific `"Runtime Schema Definition Error"`.
   - Kept `DFDLErrorKind::Parse` in `crates/dfdl-parser/src/element/checks/prefix.rs`, updated doc/inline comments, registered `pl_check_prefix_facets_before_use5` under `UpstreamDefectKind::ExpectedParseError` in `upstream_defects.rs`, and updated `UPSTREAM_TDML_DEFECTS.md` (79 → 80 xfailed; 4,608 → 4,607 strictly passed; 0 failed).

---

## 3. Domain Review Remarks

- **DFDL 1.0 Conformance:** Every behavioral change is backed by either `GFD.240.pdf` directly or existing strict-mode conformance matrices (`dfdl-fallback-conformance` 156/156). No Daffodil implementation quirk was treated as normative.
- **Rust Safety / `#![no_std]` / Clippy:** `clippy --workspace --all-targets -- -D warnings` exited 0 with zero warnings across all workspace crates and test targets. All 16 `#![no_std]` core crates pass `cargo check --no-default-features` cleanly.
- **Encoding & Escaping:** Verified `encode_into_with_utf16_width` (`Fixed` preserves surrogate pairs and round-trips PUA `U+E800..=U+EFFF` to raw `0xD800..=0xDFFF` code units), `Delimiters` tail escaping (`a\:!\b` with `eec`, `Unparse` error without `eec`), and `EscapeBlock` trailing `eec` doubling when `block_end` shares `esc_prefix`.
- **Minor Observation (non-blocking, tracked for follow-up):** Inline `<xs:complexType>` annotations in `crates/dfdl-schema/src/compiler/elements/mod.rs:722-763` still emit `complex_type_annotation_warn` (warning) whereas named `<xs:complexType>` definitions in `schema_doc/types.rs` now raise `SchemaDefinition` (`AUD-08`). Worth reconciling explicitly if Wave 3 or strict-mode audits expect uniform SDE across inline and named `xs:complexType` annotations.
- **Minor Observation (doc hygiene):** In `crates/dfdl-tests/UPSTREAM_TDML_DEFECTS.md`, the prose breakdown paragraph below the header still references older sub-totals (`77`/`66`/`59`) while the header and table now list **80** active entries including `pl_check_prefix_facets_before_use5`. Clean up in the next doc pass.

---

## 4. Verification Results (All Executed & Passed)

| # | Check | Result |
| :-: | :--- | :--- |
| 1 | `cargo fmt --all && cargo fmt --all -- --check` | **PASS** (0 diffs) |
| 2 | `cargo clippy --workspace --all-targets -- -D warnings` | **PASS** (0 warnings) |
| 3 | `cargo check -p <crate> --no-default-features` (16 core crates) | **PASS** (16/16) |
| 4 | `differential_backend_parity` | **PASS** (`2/2`; `schemas=27`, `validator_eligible=12`, `jit_eligible=8`, `total_vectors=950`) |
| 5 | `dfdl-fallback-conformance` | **PASS** (`156/156` across all 6 TDML files, `0` failed) |
| 6 | TDML helper tests (`test_apache_daffodil_official_tdml_suite_`) | **PASS** (`2/2`) |
| 7 | Workspace tests (`--skip test_apache_daffodil_official_tdml_suite --skip test_dfdlschema_jpeg`) | **PASS** (`1,390 passed`, `0 failed`, `9 ignored`; up +17 from Wave 1's `1,373`) |
| 8 | Release official Apache Daffodil TDML suite | **PASS** (`4,687 total`: `4,607 passed` [98.3%], `80 XFailed` [1.7%], `0 failed` [0.0%], `8.89 s`) |
| 9 | Release `test_dfdlschema_jpeg` | **PASS** (`JPEG: 6/6`, `JPEG-main: 2/2`, `45.18 s`) |

### Note on New Wave 2 Unit Tests (All Passing)
- `dfdl-regex`: `test_aud09_unicode_case_fold_prefilter`
- `dfdl-kernel`: `test_aud09_leap_year_standard_offset_outside_1900_2100`, `test_aud10_default_reference_year_is_deterministic`
- `dfdl-encodings`: `test_aud05_encode_into_with_utf16_width_bmp_and_surrogate`
- `dfdl-sir`: `test_aud05_delimiters_tail_escape_char_requires_eec`, `test_aud05_escape_block_trailing_eec_when_block_end_shares_prefix`
- `dfdl-hir`: `test_aud06_end_of_parent_nested_inside_delimited_parent_rejected`
- `dfdl-parser`: `test_aud10_parse_into_arena_with_reference_year`, `test_aud07_discriminated_choice_preserves_parse_error_under_tiny_backtrack_limit`, `test_aud07_prefix_includes_underflow_backtracks_in_choice`, `test_aud06_binary_string_error_policy_and_utf16_chars`, `test_aud05_pad_trimmed_before_escape_scheme`
- `dfdl-schema`: 5 tests in `crates/dfdl-schema/src/compiler/tests/wave2_conformance.rs` covering `AUD-04` and `AUD-08`.
