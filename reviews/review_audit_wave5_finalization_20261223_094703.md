# Multi-Domain Review — AI-DFDL Technical Audit Finalization (Wave 5)

- **Timestamp**: `2026-12-23T09:47:03+01:00` (`20261223_094703`)
- **Branch**: `chore/remove-unused-crates` (on top of `dfe5243`)
- **Scope**: Finalize remaining Wave 5 code and hygiene audit items (`AUD-H17`, `AUD-H14` invariant verification & coverage, `AUD-M07(c)`, `AUD-M12` residuals, `AUD-L03` all 6 items, `AUD-L02` residuals, and `ProcessingFailureKind::InvalidBooleanRep` test assertion).

---

## 1. Changes Applied

### 1.1 DFDL 1.0 Conformance & Symmetry
- **`AUD-H17` (Leading-`P` number patterns):**
  - Updated [format.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-kernel/src/shared/numbers/format.rs) and [zoned.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-kernel/src/shared/numbers/zoned.rs) so leading-`P` formatting retains `target_digits = digit_slots.max(min_digits/req_digits)` instead of trimming below `digit_slots`. For normative `P+0+` patterns `min_digits == digit_slots` (behavior unchanged); direct kernel callers passing `PP00#`/`PP0##` now round-trip cleanly without 10× scale loss.
  - Confirmed `CompiledNumberPattern::compile_and_validate("PP00#", ...)` and `validate_zoned_pattern("+PP00#")` reject `#` after leading `P` with `SchemaDefinition` per GFD.240 §13.6.
- **`AUD-H14` (`EscapeCharacterPolicy::Delimiters` overlapping multi-character delimiters):**
  - **Verified invariant (preserved):** In [escape.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/common/escape.rs), `best_len` advancement MUST be kept under `EscapeCharacterPolicy::Delimiters` because the parser (`dfdl-parser/src/text/escape.rs`) only strips `ec` when immediately followed by a complete active delimiter and consumes the full delimiter width. Advancing by `first_ch.len_utf8()` would emit `"/:/::"` for `":::"`, leaking a literal `/` because `":/"` is not an active delimiter.
  - Documented this invariant inline and added `test_es_24_aud_h14_delimiters_policy_overlapping_multi_char_roundtrip` in [escape_scheme_conformance.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/tests/escape_scheme_conformance.rs) covering `":::"`, `"::::"` with terminator `"::"` and `"abcd"`/`"abbc"` with overlapping separator `"ab"` / terminator `"bc"`.
- **`AUD-M12` (`Base64MimeLayer` & parser/unparser layer alignment parity):**
  - **Option A selected for `Base64MimeLayer`:** Kept strict RFC 2045 §6.8 / RFC 4648 validation in [base64.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-layers/src/base64.rs) (non-Base64 bytes return `DFDLErrorKind::Parse` rather than silently truncating malformed payloads like `b"YWJj!!invalid"`, preserving existing `test_layers_p1_3_fixes`). Updated doc comments to state that unpadded payloads rely on EOF or an enclosing `boundaryMark`/`fixedLength`/`bit_limit` boundary.
  - Added byte-alignment check (`DFDLErrorKind::Parse` + `DFDLErrorCode::NotByteAligned`) in `LayerParseInput::Transformed` in [layer_exec.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/groups/layer_exec.rs) to match `UnparserEngine::unparse_layered_sequence_term`. Left `LayerParseInput::InPlace` untouched for bit-oriented layers.
  - Added parser parity assertion using an isolated `dfdl_layers::register_all` registry in [fast_path_differential_parity.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/tests/fast_path_differential_parity.rs).

### 1.2 Memory Safety, Robustness & Edge Cases
- **`AUD-M07(c)` (`format_virtual_decimal_str`):**
  - Bounded `|scale|` with `MAX_VIRTUAL_DECIMAL_SCALE = 1_048_576`, replaced infallible `String::with_capacity`/`format!` allocations with `try_reserve_exact` returning `DFDLErrorKind::ImplementationLimit`, updated all callers in [binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/binary.rs), and added `i32::MAX`/`i32::MIN` regression assertions in [binary_comprehensive.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/tests/binary_comprehensive.rs).
- **`AUD-L03` (6 targeted cleanups):**
  1. Added `InfosetPath::try_parse` returning `DFDLResult<Self>` in [path.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/path.rs) (`InfosetPath::parse` delegates to it for compatibility).
  2. Replaced monotonic `if_count` with per-delimiter-level `if_counts: [usize; MAX_EXPR_AST_DEPTH + 1]` and `active_if_depth` in [parser.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/parser.rs) so sequential parenthesized `(if (...) then ... else ...)` expressions no longer exhaust depth while nested/unparenthesized chains remain bounded.
  3. Fixed `canonicalize_decimal_lexical` in [value.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-infoset/src/value.rs) to emit `"0"` for empty integer parts (`".5"` → `"0.5"`, `"-.5"` → `"-0.5"`).
  4. Added localized `QQQQ` wide-quarter tables and `format_quarter_wide_for_lang` / `match_quarter_wide_for_lang` (`en`, `de`, `fr`, `es`, `ru`, `it`, `pt`, `ja`, `zh`) in [locale.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-kernel/src/shared/calendar/locale.rs), wired through [format.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-kernel/src/shared/calendar/format.rs) and [pattern_scan.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/calendar/parse/pattern_scan.rs).
  5. Passed `Some(self.schema.term_origin_namespaces(term.id, ExprOrigin::InputValueCalc))` in [ivc.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/element/occurrence/ivc.rs).
  6. Changed `BitReader::lookahead_bits` in [bitstream.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-io/src/io/bitstream.rs) to preserve `e.is_fatal()` instead of only `ImplementationLimit`.

### 1.3 Hygiene & Test Coverage
- **`AUD-L02` residuals:**
  - Synced [UPSTREAM_TDML_DEFECTS.md](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/UPSTREAM_TDML_DEFECTS.md) header counts (`81` active official TDML `xfailed` entries / `89` total table entries; `4,606` passed, `0` failed across `4,687` cases) and added `xsDateTime_constructor_06` to §1.3.
  - Translated [coverage.sh](file:///Users/jean-baptiste/AI-DFDL/scripts/coverage.sh) to English and gated automatic `cargo install cargo-llvm-cov --locked` behind `AUTO_INSTALL=1`.
- **Enum variant coverage gap:** Added explicit `ProcessingFailureKind::InvalidBooleanRep` assertion in [tests.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-validator/src/tests.rs).

---

## 2. Additional Bugs Caught & Fixed by Wave 5 Tests

1. **`match_quarter_table` case-folding bug (`dfdl-kernel`):** `match_prefix_unicode_ci` expects a lowercase `pattern`, so `"3. Quartal"` failed to match until `qname.to_lowercase()` was passed.
2. **`BitReader::read_bits` fatal error swallowing (`dfdl-io`):** All 7 aligned whole-word fast paths (`8`, `16`, `32`, `64` bits, MSBF/LSBF) downgraded fatal `ByteSource` errors to EOF via `.map_err(|_| self.insufficient_bits_err(...))`. Fixed all 7 to preserve `e.is_fatal()`.
3. **Mock vs real layer test blind spot (`dfdl-tests`):** `init_test_layers()` registers `MockTwoByteSwap` (`LayerParseInput::InPlace`) instead of `dfdl_layers::ByteSwapLayer` (`LayerParseInput::Transformed`). Updated the parity test to attach an isolated `dfdl_layers::register_all` registry.

---

## 3. Verification Results

| Check | Result |
| :--- | :--- |
| `bash -n scripts/coverage.sh` | **PASS** |
| `cargo fmt --all -- --check` | **PASS** |
| `cargo clippy --workspace --all-targets -- -D warnings` | **PASS** (0 warnings) |
| `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps` | **PASS** (0 warnings) |
| `cargo check --no-default-features` (8 modified core crates) | **PASS** |
| `dfdl-io --lib` | **24/24 PASS** |
| `dfdl-kernel --lib` | **22/22 PASS** (incl. `test_aud_h17_leading_p_optional_hash_roundtrip`) |
| `dfdl-layers --lib` | **22/22 PASS** (incl. strict `test_layers_p1_3_fixes`) |
| `dfdl-parser --lib` | **137/137 PASS** (incl. `AUD-M07(c)` extreme virtual decimal scale check) |
| `dfdl-validator --lib` | **7/7 PASS** (incl. `InvalidBooleanRep` assertion) |
| `audit_wave3_conformance` | **5/5 PASS** (incl. `test_aud_h17_l03_wave5_cleanups`) |
| `escape_scheme_conformance` | **24/24 PASS** (incl. `test_es_24_aud_h14_delimiters_policy_overlapping_multi_char_roundtrip`) |
| `fast_path_differential_parity` | **18/18 PASS** (incl. real `ByteSwapLayer` `NotByteAligned` parity) |
| `dfdl-fallback-conformance` | **7/7 PASS** |
| `test_apache_daffodil_official_tdml_suite` (`--release`) | **PASS** (`1 passed; 0 failed` in `8.66s`) |
| `graft build` | **PASS** (`8,290` nodes, `15,085` edges, `518` cards) |

*(Disk hygiene note: `target/debug/incremental` reached 15 GB and triggered `os error 28`; it was cleared and `dfdl-parser`/`dfdl-validator` were verified with `CARGO_INCREMENTAL=0`.)*

---

## 4. Remaining Non-Code / Operational Audit Item

- **`AUD-M14` (Supply chain):** Manual human review of the 82 third-party `cargo-vet` exemptions in `supply-chain/config.toml` (not auto-certified).
- **Pre-audit operational steps:** Extended `cargo fuzz run` soak on the 3 new fuzz targets (`fuzz_jit`, `fuzz_expression`, `fuzz_unparser_arbitrary`) and confirming CI green after commit/push.
